//! Provider interface.
use super::*;

#[async_trait]
impl Provider for MultiProvider {
    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        // N-6: serialize identical in-flight dispatches. The guard is held
        // by the returned stream, so the slot frees exactly when the
        // dispatch is fully consumed or abandoned.
        let fingerprint = crate::alphacode_provider_core::request_dedup::request_fingerprint(
            self.name(),
            &self.model(),
            system,
            tools,
            messages,
        );
        let guard = crate::alphacode_provider_core::request_dedup::acquire(fingerprint).await;
        let stream = self
            .complete_with_failover(
                messages,
                tools,
                CompletionMode::Unified { system },
                resume_session_id,
            )
            .await?;
        Ok(crate::alphacode_provider_core::request_dedup::guard_stream(
            stream, guard,
        ))
    }

    /// Split system prompt completion - delegates to underlying provider for better caching
    async fn complete_split(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        // N-6 dedup, as in `complete`: the split parts fingerprint as
        // the joined system string without copying it; the dispatch
        // itself is unchanged.
        let fingerprint = crate::alphacode_provider_core::request_dedup::request_fingerprint_split(
            self.name(),
            &self.model(),
            system_static,
            system_dynamic,
            tools,
            messages,
        );
        let guard = crate::alphacode_provider_core::request_dedup::acquire(fingerprint).await;
        let stream = self
            .complete_with_failover(
                messages,
                tools,
                CompletionMode::Split {
                    system_static,
                    system_dynamic,
                },
                resume_session_id,
            )
            .await?;
        Ok(crate::alphacode_provider_core::request_dedup::guard_stream(
            stream, guard,
        ))
    }

    fn name(&self) -> &str {
        match self.active_provider() {
            ActiveProvider::Claude => "Claude",
            ActiveProvider::OpenAI => "OpenAI",
            ActiveProvider::Copilot => "Copilot",
            ActiveProvider::Antigravity => "Antigravity",
            ActiveProvider::Gemini => "Gemini",
            ActiveProvider::Cursor => "Cursor",
            ActiveProvider::Bedrock => "Bedrock",
            ActiveProvider::OpenRouter => "OpenRouter",
            ActiveProvider::Muse => "Muse.ai",
        }
    }

    fn display_name(&self) -> String {
        // The OpenRouter slot multiplexes the public aggregator and every
        // direct OpenAI-compatible profile (NVIDIA NIM, DeepSeek, ...). Ask the
        // active execution runtime for its own label so the UI reflects the
        // profile selected at runtime rather than the fixed "OpenRouter" name.
        if matches!(self.active_provider(), ActiveProvider::OpenRouter)
            && let Some(execution) = self.active_openrouter_execution_provider()
        {
            return execution.runtime_display_name();
        }
        self.name().to_string()
    }

    fn model(&self) -> String {
        match self.active_provider() {
            ActiveProvider::Claude => {
                // Prefer anthropic if available
                if let Some(anthropic) = self.anthropic_provider() {
                    anthropic.model()
                } else if let Some(claude) = self.claude_provider() {
                    claude.model()
                } else {
                    crate::alphacode_provider_core::DEFAULT_CLAUDE_MODEL.to_string()
                }
            }
            ActiveProvider::OpenAI => {
                self.openai_provider()
                    .map(|o| o.model())
                    .unwrap_or_else(|| {
                        crate::alphacode_provider_core::DEFAULT_OPENAI_MODEL.to_string()
                    })
            }
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "claude-sonnet-4".to_string()),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "default".to_string()),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "gemini-2.5-pro".to_string()),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "composer-2.5".to_string()),
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "anthropic.claude-3-5-sonnet-20241022-v2:0".to_string()),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "anthropic/claude-sonnet-4".to_string()),
            ActiveProvider::Muse => self
                .muse_provider()
                .map(|o| o.model())
                .unwrap_or_else(|| "muse".to_string()),
        }
    }

    fn active_resolved_credential(
        &self,
    ) -> Option<crate::alphacode_provider_core::ResolvedCredential> {
        use crate::alphacode_provider_core::ResolvedCredential;
        match self.active_provider() {
            ActiveProvider::Claude => {
                let anthropic = self.anthropic_provider()?;
                Some(match anthropic.credential_mode() {
                    anthropic::AnthropicCredentialMode::OAuth => ResolvedCredential::Oauth,
                    anthropic::AnthropicCredentialMode::ApiKey => ResolvedCredential::ApiKey,
                    // Auto prefers OAuth (Claude subscription) when available,
                    // otherwise falls back to the API key. Mirror that exactly.
                    anthropic::AnthropicCredentialMode::Auto => {
                        if crate::alphacode_base::auth::claude::load_credentials().is_ok() {
                            ResolvedCredential::Oauth
                        } else {
                            ResolvedCredential::ApiKey
                        }
                    }
                })
            }
            ActiveProvider::OpenAI => {
                let openai = self.openai_provider()?;
                Some(match openai.credential_mode() {
                    openai::OpenAICredentialMode::OAuth => ResolvedCredential::Oauth,
                    openai::OpenAICredentialMode::ApiKey => ResolvedCredential::ApiKey,
                    // Auto resolves to OAuth first when available, otherwise API key.
                    openai::OpenAICredentialMode::Auto => {
                        if crate::alphacode_base::auth::codex::load_oauth_credentials().is_ok() {
                            ResolvedCredential::Oauth
                        } else {
                            ResolvedCredential::ApiKey
                        }
                    }
                })
            }
            _ => None,
        }
    }

    fn credential_mode(&self) -> CredentialMode {
        let active = self.active_provider();
        match active {
            ActiveProvider::Claude => self
                .anthropic_provider()
                .map(|provider| provider.credential_mode())
                .unwrap_or(CredentialMode::Auto),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|provider| provider.credential_mode())
                .unwrap_or(CredentialMode::Auto),
            _ => CredentialMode::Auto,
        }
    }

    fn set_credential_mode(&self, mode: CredentialMode) -> Result<()> {
        let active = self.active_provider();
        match active {
            ActiveProvider::Claude => self
                .anthropic_provider()
                .ok_or_else(|| anyhow!("Anthropic provider is not configured"))?
                .set_credential_mode(mode)?,
            ActiveProvider::OpenAI => self
                .openai_provider()
                .ok_or_else(|| anyhow!("OpenAI provider is not configured"))?
                .set_credential_mode(mode)?,
            _ if mode == CredentialMode::Auto => return Ok(()),
            _ => anyhow::bail!(
                "Provider {} does not support OAuth/API-key credential selection",
                Self::provider_label(active)
            ),
        }
        self.set_active_provider(active);
        Ok(())
    }

    fn active_explicit_credential(
        &self,
    ) -> Option<crate::alphacode_provider_core::ResolvedCredential> {
        use crate::alphacode_provider_core::ResolvedCredential;
        // Only report an *explicit* in-memory pin. Auto mode returns `None` so
        // callers fall back to their cheaper cached heuristic without forcing
        // a disk read on every frame. This stays in lockstep with
        // `active_resolved_credential`'s explicit arms above.
        match self.active_provider() {
            ActiveProvider::Claude => match self.anthropic_provider()?.credential_mode() {
                anthropic::AnthropicCredentialMode::OAuth => Some(ResolvedCredential::Oauth),
                anthropic::AnthropicCredentialMode::ApiKey => Some(ResolvedCredential::ApiKey),
                anthropic::AnthropicCredentialMode::Auto => None,
            },
            ActiveProvider::OpenAI => match self.openai_provider()?.credential_mode() {
                openai::OpenAICredentialMode::OAuth => Some(ResolvedCredential::Oauth),
                openai::OpenAICredentialMode::ApiKey => Some(ResolvedCredential::ApiKey),
                openai::OpenAICredentialMode::Auto => None,
            },
            _ => None,
        }
    }

    fn supports_image_input(&self) -> bool {
        match self.active_provider() {
            ActiveProvider::Claude => self
                .anthropic_provider()
                .map(|provider| provider.supports_image_input())
                .or_else(|| {
                    self.claude_provider()
                        .map(|provider| provider.supports_image_input())
                })
                .unwrap_or(false),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::Muse => false,
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|provider| provider.supports_image_input())
                .unwrap_or(false),
        }
    }

    fn set_model(&self, model: &str) -> Result<()> {
        self.spawn_anthropic_catalog_refresh_if_needed();
        self.spawn_openai_catalog_refresh_if_needed();
        // Keep the current snapshot for catalog-based resolution. A successful
        // switch invalidates it through set_active_provider; failed requests
        // leave the still-valid catalog available for the next attempt.

        let requested_model = model.trim();
        if requested_model.is_empty() {
            anyhow::bail!("Model cannot be empty");
        }

        if let Some((profile, target_model)) = Self::openai_compatible_model_prefix(requested_model)
        {
            // The picker runs in a different process from the daemon. An
            // explicit selection of the anonymous automatic route is itself
            // opt-in. Keep discovery and startup gated by the local reveal.
            if profile.id == crate::provider_catalog::ALPHACLOUD_PROFILE_ID
                && !profile.requires_api_key
                && crate::provider_catalog::is_alphacloud_builtin_model(target_model)
            {
                return self.bind_compatible_model(profile, target_model);
            }
            return self.set_model_on_openai_compatible_profile(profile, target_model);
        }

        // User-defined named provider profiles from config (`[providers.<name>]`).
        // The model picker emits `<name>:<model>` specs for their routes
        // (issue #444), so the switch must bind that profile's runtime instead
        // of falling through to global model-name heuristics.
        if let Some((profile_name, target_model)) =
            Self::named_provider_profile_model_prefix(requested_model)
        {
            return self.set_model_on_named_provider_profile(&profile_name, &target_model);
        }

        // Provider-prefixed model names are explicit routing directives. They
        // must never silently fall through to another provider when the target
        // is unavailable.
        if let Some((target, prefix, target_model)) =
            explicit_model_provider_prefix(requested_model)
        {
            // The single canonical parser decides whether this prefix pins a
            // dual-auth credential (and which provider/mode). Bare `claude:` /
            // `openai:` prefixes route without pinning a credential.
            let pinned =
                crate::alphacode_provider_core::AuthRoute::parse_explicit_credential_prefix(prefix);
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
            if openai_credential_mode.is_some() || anthropic_credential_mode.is_some() {
                return self.set_model_on_provider_with_credential_modes(
                    target,
                    target_model,
                    openai_credential_mode,
                    anthropic_credential_mode,
                );
            }
            return self.set_model_on_provider(target, target_model);
        }

        if let Some(request) = self.connected_catalog_model_request(requested_model) {
            return self.set_model(&request);
        }

        // A custom OpenAI-compatible endpoint owns opaque, provider-local model
        // IDs. Keep unprefixed names on that active endpoint, even when they
        // resemble a globally known model family. Picker and slash-command
        // route specs carry explicit prefixes, so the branch above can switch
        // to any configured provider at any time.
        if self.active_provider() == ActiveProvider::OpenRouter
            && self
                .active_openrouter_execution_provider()
                .is_some_and(|provider| !provider.supports_provider_routing_features())
        {
            // Only route through the active compatible profile if the model
            // actually belongs to it (has the profile prefix). Models without
            // the prefix (e.g. "anthropic/claude-sonnet-4") should fall through
            // to the generic OpenRouter path which clears the active profile.
            if let Some(profile_id) = ProviderRegistry::new(self).active_compatible_profile_id()
                && let Some(profile) =
                    crate::provider_catalog::openai_compatible_profile_by_id(&profile_id)
                && Self::openai_compatible_model_prefix(requested_model)
                    .is_some_and(|(p, _)| p.id == profile.id)
            {
                return self.set_model_on_openai_compatible_profile(profile, requested_model);
            }
            return self.set_model_on_provider(ActiveProvider::OpenRouter, requested_model);
        }

        // Normalize Copilot-style model names (dots -> hyphens) to canonical form.
        // e.g. "claude-opus-4.6" -> "claude-opus-4-6" so Anthropic accepts it.
        let model = if let Some(canonical) = normalize_copilot_model_name(requested_model) {
            canonical
        } else {
            requested_model
        };

        if let Some((base_model, provider_pin)) = model.rsplit_once('@')
            && !provider_pin.trim().is_empty()
            && let Some(openrouter_model) = openrouter_catalog_model_id(base_model)
        {
            return self.set_model_on_provider(
                ActiveProvider::OpenRouter,
                &format!("{}@{}", openrouter_model, provider_pin),
            );
        }

        // Models with a '/' are typically OpenRouter-style IDs
        // (e.g. `qwen/qwen3.8-max-free`, `deepseek/deepseek-chat`).
        // Check if ANY configured OpenAI-compatible profile owns this model
        // BEFORE provider_for_model, which claims ALL "/" models as OpenRouter.
        if model.contains('/') {
            let active_profile_id = ProviderRegistry::new(self).active_compatible_profile_id();
            // First check the active profile (fast path).
            if let Some(profile_id) = &active_profile_id
                && let Some(profile) =
                    crate::provider_catalog::openai_compatible_profile_by_id(profile_id)
            {
                let static_models =
                    crate::provider_catalog::openai_compatible_profile_static_models(profile);
                if static_models.iter().any(|m| m == model) {
                    return self.set_model_on_openai_compatible_profile(profile, model);
                }
            }
            // Active profile doesn't own this "/" model — check all configured
            // profiles so models from other profiles aren't misrouted to OpenRouter.
            for profile in crate::provider_catalog::openai_compatible_profiles() {
                if active_profile_id.as_deref() == Some(profile.id) {
                    continue; // already checked above
                }
                if crate::provider_catalog::openai_compatible_profile_is_configured(*profile) {
                    let static_models =
                        crate::provider_catalog::openai_compatible_profile_static_models(*profile);
                    if static_models.iter().any(|m| m == model) {
                        return self.set_model_on_openai_compatible_profile(*profile, model);
                    }
                }
            }
        }

        // Detect which provider an unprefixed model belongs to.
        let target_provider = provider_for_model(model);
        if let Some(target_provider) = target_provider
            && let Some(target) = provider_from_model_key(target_provider)
        {
            self.set_model_on_provider(target, model)
        } else if model.contains('/') {
            // "/" model not owned by any active profile — fall back to OpenRouter.
            if self.openrouter_provider().is_some() {
                self.set_model_on_provider(ActiveProvider::OpenRouter, model)
            } else {
                self.set_model_on_provider(self.active_provider(), model)
            }
        } else {
            // Unknown model - try current provider.
            self.set_model_on_provider(self.active_provider(), model)
        }
    }

    fn set_route_selection(&self, selection: &RouteSelection) -> Result<()> {
        if selection.model.trim().is_empty() {
            anyhow::bail!("Model cannot be empty");
        }

        // Routing-prefix policy lives once in RouteSelection::routed_model_spec
        // so this orchestrator and every single-runtime provider agree on the
        // spec string. set_model then dispatches it to the right sub-provider.
        self.set_model(&selection.routed_model_spec())
    }

    fn available_models(&self) -> Vec<&'static str> {
        let mut models = Vec::new();
        models.extend_from_slice(ALL_CLAUDE_MODELS);
        models.extend_from_slice(ALL_OPENAI_MODELS);
        models
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        // Helper: surface at least the current model when the underlying runtime
        // returns an empty list. The default `Provider::available_models()` is
        // empty, so without this any openai-compatible profile that has not
        // yet completed its `/models` cache prefetch would falsely look like a
        // provider with no switchable models, and `/model` would error with
        // "Model switching is not available for this provider.".
        let with_current = |provider: &dyn Provider, mut models: Vec<String>| -> Vec<String> {
            if models.is_empty() {
                let current = provider.model();
                if !current.trim().is_empty() {
                    models.push(current);
                }
            }
            models
        };
        match self.active_provider() {
            ActiveProvider::Claude => {
                if let Some(anthropic) = self.anthropic_provider() {
                    with_current(&*anthropic, anthropic.available_models_for_switching())
                } else if let Some(claude) = self.claude_provider() {
                    with_current(&*claude, claude.available_models_for_switching())
                } else {
                    Vec::new()
                }
            }
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|openai| with_current(&*openai, openai.available_models_for_switching()))
                .unwrap_or_default(),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|copilot| with_current(&*copilot, copilot.available_models_for_switching()))
                .unwrap_or_default(),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|antigravity| {
                    with_current(&*antigravity, antigravity.available_models_for_switching())
                })
                .unwrap_or_default(),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|gemini| with_current(&*gemini, gemini.available_models_for_switching()))
                .unwrap_or_default(),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|cursor| with_current(&*cursor, cursor.available_models_for_switching()))
                .unwrap_or_default(),
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|bedrock| with_current(&*bedrock, bedrock.available_models_for_switching()))
                .unwrap_or_default(),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|openrouter| {
                    with_current(&*openrouter, openrouter.available_models_for_switching())
                })
                .unwrap_or_default(),
            // Muse exposes a single stateful agent, not a model list; the
            // picker shows the agent itself rather than invented model ids.
            ActiveProvider::Muse => self
                .muse_provider()
                .map(|muse| with_current(&*muse, Vec::new()))
                .unwrap_or_default(),
        }
    }

    fn available_models_display(&self) -> Vec<String> {
        self.fresh_routes_memo_entry().listable_models.clone()
    }

    fn available_providers_for_model(&self, model: &str) -> Vec<String> {
        if let Some(model) = openrouter_catalog_model_id(model)
            && let Some(openrouter) = self.openrouter_provider()
        {
            return openrouter.available_providers_for_model(&model);
        }
        Vec::new()
    }

    fn available_providers_for_model_in_memory(&self, model: &str) -> Vec<String> {
        if let Some(model) = openrouter_catalog_model_id(model)
            && let Some(openrouter) = self.openrouter_provider()
        {
            return openrouter.available_providers_for_model_in_memory(&model);
        }
        Vec::new()
    }

    fn provider_details_for_model(&self, model: &str) -> Vec<(String, String)> {
        if let Some(model) = openrouter_catalog_model_id(model)
            && let Some(openrouter) = self.openrouter_provider()
        {
            return openrouter.provider_details_for_model(&model);
        }
        Vec::new()
    }

    fn preferred_provider(&self) -> Option<String> {
        if let Some(openrouter) = self.openrouter_provider()
            && matches!(
                *self
                    .active
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
                ActiveProvider::OpenRouter
            )
        {
            return openrouter.preferred_provider();
        }
        None
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        self.fresh_routes_memo_entry().routes.clone()
    }

    async fn prefetch_models(&self) -> Result<()> {
        let active = self.active_provider();
        let result = match active {
            ActiveProvider::Claude => {
                let provider = self.anthropic_provider().or_else(|| self.claude_provider());
                if let Some(p) = provider {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::OpenAI => {
                if let Some(p) = self.openai_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::OpenRouter => {
                if let Some(p) = self.openrouter_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Copilot => {
                let provider = self
                    .copilot_api
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                if let Some(p) = provider {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Antigravity => {
                if let Some(p) = self.antigravity_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Gemini => {
                if let Some(p) = self.gemini_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Cursor => {
                if let Some(p) = self.cursor_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Bedrock => {
                if let Some(p) = self.bedrock_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
            ActiveProvider::Muse => {
                if let Some(p) = self.muse_provider() {
                    p.prefetch_models().await
                } else {
                    Ok(())
                }
            }
        };

        if let Err(err) = result {
            crate::logging::warn(&format!(
                "Failed to prefetch models for active provider {:?}: {}",
                active, err
            ));
        }

        self.invalidate_routes_memo_globally();
        Ok(())
    }

    fn on_auth_changed(&self) {
        self.handle_auth_changed(false);
    }

    fn on_auth_changed_preserve_current_provider(&self) {
        self.handle_auth_changed(true);
    }

    fn auth_model_refresh_pending(&self) -> bool {
        self.post_auth_refreshes_pending
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
    }

    async fn invalidate_credentials(&self) {
        if let Some(anthropic) = self.anthropic_provider() {
            anthropic.invalidate_credentials().await;
        }
        if let Some(openai) = self.openai_provider() {
            openai.invalidate_credentials().await;
        }
    }

    fn handles_tools_internally(&self) -> bool {
        match self.active_provider() {
            ActiveProvider::Claude => {
                // Direct API does NOT handle tools internally - alphacode executes them
                if self.anthropic_provider().is_some() {
                    false
                } else {
                    self.claude_provider()
                        .map(|c| c.handles_tools_internally())
                        .unwrap_or(false)
                }
            }
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.handles_tools_internally())
                .unwrap_or(false),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|o| o.handles_tools_internally())
                .unwrap_or(false),
            ActiveProvider::Antigravity => false,
            ActiveProvider::Gemini => false,
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|o| o.handles_tools_internally())
                .unwrap_or(false),
            ActiveProvider::Bedrock => false, // alphacode executes Bedrock tool calls
            ActiveProvider::OpenRouter => false, // alphacode executes tools
            // Muse responses are plain prose from a remote agent; Alphacode
            // always executes tools locally, never interprets Muse text as
            // commands.
            ActiveProvider::Muse => false,
        }
    }

    fn reasoning_effort(&self) -> Option<String> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => self
                .anthropic_provider()
                .and_then(|provider| provider.reasoning_effort()),
            ActiveProvider::OpenAI => self.openai_provider().and_then(|o| o.reasoning_effort()),
            ActiveProvider::Copilot => self.copilot_provider().and_then(|o| o.reasoning_effort()),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .and_then(|o| o.reasoning_effort()),
            _ => None,
        }
    }

    fn set_reasoning_effort(&self, effort: &str) -> Result<()> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => self
                .anthropic_provider()
                .ok_or_else(|| anyhow::anyhow!("Anthropic provider not available"))?
                .set_reasoning_effort(effort),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .ok_or_else(|| anyhow::anyhow!("OpenAI provider not available"))?
                .set_reasoning_effort(effort),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .ok_or_else(|| anyhow::anyhow!("Copilot provider not available"))?
                .set_reasoning_effort(effort),
            ActiveProvider::OpenRouter => {
                // Prefer the active compat profile, then fall back to the
                // real OpenRouter slot. Either way we get the openai-compatible
                // wire protocol so reasoning-effort is meaningful here.
                let provider = self
                    .active_openrouter_execution_provider()
                    .or_else(|| {
                        let registry = ProviderRegistry::new(self);
                        registry
                            .active_compatible_profile_id()
                            .and_then(|id| registry.compatible_profile(&id))
                            .or_else(|| registry.real_openrouter())
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "OpenAI-compatible provider not available: please log in to an OpenAI-compatible profile first"
                        )
                    })?;
                provider.set_reasoning_effort(effort)
            }
            _ => Err(anyhow::anyhow!(
                "Reasoning effort is only supported for OpenAI, Anthropic, and compatible reasoning models"
            )),
        }
    }

    fn available_efforts(&self) -> Vec<&'static str> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => self
                .anthropic_provider()
                .map(|provider| provider.available_efforts())
                .unwrap_or_default(),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.available_efforts())
                .unwrap_or_default(),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|o| o.available_efforts())
                .unwrap_or_default(),
            ActiveProvider::Copilot => match self.copilot_provider() {
                Some(provider) => provider.available_efforts(),
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn service_tier(&self) -> Option<String> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => {
                self.anthropic_provider().and_then(|a| a.service_tier())
            }
            ActiveProvider::OpenAI => self.openai_provider().and_then(|o| o.service_tier()),
            _ => None,
        }
    }

    fn set_service_tier(&self, service_tier: &str) -> Result<()> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => self
                .anthropic_provider()
                .ok_or_else(|| anyhow::anyhow!("Anthropic provider not available"))?
                .set_service_tier(service_tier),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .ok_or_else(|| anyhow::anyhow!("OpenAI provider not available"))?
                .set_service_tier(service_tier),
            _ => Err(anyhow::anyhow!(
                "Service tier switching is only supported for OpenAI models and Claude Opus 4.8"
            )),
        }
    }

    fn available_service_tiers(&self) -> Vec<&'static str> {
        match self.active_provider() {
            ActiveProvider::Claude if !self.use_claude_cli => self
                .anthropic_provider()
                .map(|a| a.available_service_tiers())
                .unwrap_or_default(),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.available_service_tiers())
                .unwrap_or_default(),
            _ => vec![],
        }
    }

    fn native_compaction_mode(&self) -> Option<String> {
        match self.active_provider() {
            ActiveProvider::OpenAI => self
                .openai_provider()
                .and_then(|o| o.native_compaction_mode()),
            _ => None,
        }
    }

    fn native_compaction_threshold_tokens(&self) -> Option<usize> {
        match self.active_provider() {
            ActiveProvider::OpenAI => self
                .openai_provider()
                .and_then(|o| o.native_compaction_threshold_tokens()),
            _ => None,
        }
    }

    fn transport(&self) -> Option<String> {
        match self.active_provider() {
            ActiveProvider::OpenAI => self.openai_provider().and_then(|o| o.transport()),
            _ => None,
        }
    }

    fn set_transport(&self, transport: &str) -> Result<()> {
        match self.active_provider() {
            ActiveProvider::OpenAI => self
                .openai_provider()
                .ok_or_else(|| anyhow::anyhow!("OpenAI provider not available"))?
                .set_transport(transport),
            _ => Err(anyhow::anyhow!(
                "Transport switching is only supported for OpenAI models"
            )),
        }
    }

    fn available_transports(&self) -> Vec<&'static str> {
        match self.active_provider() {
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.available_transports())
                .unwrap_or_default(),
            ActiveProvider::Gemini => vec![],
            ActiveProvider::Cursor => vec![],
            _ => vec![],
        }
    }

    fn supports_compaction(&self) -> bool {
        match self.active_provider() {
            ActiveProvider::Claude => {
                if self.anthropic_provider().is_some() {
                    true
                } else {
                    self.claude_provider()
                        .map(|c| c.supports_compaction())
                        .unwrap_or(false)
                }
            }
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|o| o.supports_compaction())
                .unwrap_or(false),
            // Muse owns its own (large) remote context; Alphacode compaction
            // applies to locally-managed transcripts only.
            ActiveProvider::Muse => false,
        }
    }

    fn uses_alphacode_compaction(&self) -> bool {
        match self.active_provider() {
            ActiveProvider::Claude => {
                if self.anthropic_provider().is_some() {
                    true
                } else {
                    self.claude_provider()
                        .map(|c| c.uses_alphacode_compaction())
                        .unwrap_or(false)
                }
            }
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Bedrock => false,
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|o| o.uses_alphacode_compaction())
                .unwrap_or(false),
            ActiveProvider::Muse => false,
        }
    }

    async fn native_compact(
        &self,
        messages: &[Message],
        existing_summary_text: Option<&str>,
        existing_openai_encrypted_content: Option<&str>,
    ) -> Result<NativeCompactionResult> {
        match self.active_provider() {
            ActiveProvider::Claude => {
                if let Some(anthropic) = self.anthropic_provider() {
                    anthropic
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else if let Some(claude) = self.claude_provider() {
                    claude
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("Claude provider unavailable"))
                }
            }
            ActiveProvider::OpenAI => {
                if let Some(openai) = self.openai_provider() {
                    openai
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("OpenAI provider unavailable"))
                }
            }
            ActiveProvider::Copilot => {
                let provider = self.copilot_provider();
                if let Some(copilot) = provider {
                    copilot
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("Copilot provider unavailable"))
                }
            }
            ActiveProvider::Antigravity => Err(anyhow::anyhow!(
                "Antigravity does not support native compaction"
            )),
            ActiveProvider::Gemini => {
                let provider = self.gemini_provider();
                if let Some(gemini) = provider {
                    gemini
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("Gemini provider unavailable"))
                }
            }
            ActiveProvider::Cursor => {
                let provider = self.cursor_provider();
                if let Some(cursor) = provider {
                    cursor
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("Cursor provider unavailable"))
                }
            }
            ActiveProvider::Bedrock => Err(anyhow::anyhow!(
                "AWS Bedrock does not support native compaction"
            )),
            ActiveProvider::OpenRouter => {
                let provider = self.active_openrouter_execution_provider();
                if let Some(openrouter) = provider {
                    openrouter
                        .native_compact(
                            messages,
                            existing_summary_text,
                            existing_openai_encrypted_content,
                        )
                        .await
                } else {
                    Err(anyhow::anyhow!("OpenRouter provider unavailable"))
                }
            }
            ActiveProvider::Muse => Err(anyhow::anyhow!(
                "Muse.ai does not support native compaction; it manages its own remote context"
            )),
        }
    }

    fn set_premium_mode(&self, mode: PremiumMode) {
        if let Some(copilot) = self.copilot_provider() {
            copilot.set_premium_mode(mode);
        }
    }

    fn premium_mode(&self) -> PremiumMode {
        if let Some(copilot) = self.copilot_provider() {
            copilot.premium_mode()
        } else {
            PremiumMode::Normal
        }
    }

    fn drain_startup_notices(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .startup_notices
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn context_window(&self) -> usize {
        match self.active_provider() {
            ActiveProvider::Claude => {
                if let Some(anthropic) = self.anthropic_provider() {
                    anthropic.context_window()
                } else if let Some(claude) = self.claude_provider() {
                    claude.context_window()
                } else {
                    DEFAULT_CONTEXT_LIMIT
                }
            }
            ActiveProvider::OpenAI => self
                .openai_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::Muse => DEFAULT_CONTEXT_LIMIT,
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .map(|o| o.context_window())
                .unwrap_or(DEFAULT_CONTEXT_LIMIT),
        }
    }

    fn compaction_trigger_tokens(&self) -> Option<usize> {
        // Delegate to the active adapter, mirroring `context_window` above:
        // without this the funnel reports the trait default (`None`) and an
        // adapter's working-set compaction trigger is silently lost.
        match self.active_provider() {
            ActiveProvider::Claude => self
                .anthropic_provider()
                .and_then(|provider| provider.compaction_trigger_tokens())
                .or_else(|| {
                    self.claude_provider()
                        .and_then(|provider| provider.compaction_trigger_tokens())
                }),
            ActiveProvider::OpenAI => self
                .openai_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::Copilot => self
                .copilot_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::Antigravity => self
                .antigravity_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::Gemini => self
                .gemini_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::Cursor => self
                .cursor_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::Muse => None,
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
            ActiveProvider::OpenRouter => self
                .active_openrouter_execution_provider()
                .and_then(|provider| provider.compaction_trigger_tokens()),
        }
    }

    fn is_local_endpoint(&self) -> bool {
        matches!(self.active_provider(), ActiveProvider::OpenRouter)
            && self
                .active_openrouter_execution_provider()
                .is_some_and(|provider| provider.is_local_endpoint())
    }

    fn fork(&self) -> Arc<dyn Provider> {
        let current_model = self.model();
        let active = self.active_provider();

        let claude = if matches!(active, ActiveProvider::Claude) && self.claude_provider().is_some()
        {
            external::instantiate_expected_external_provider(external::CLAUDE_CLI_RUNTIME)
        } else {
            None
        };
        let anthropic = if self.anthropic_provider().is_some() {
            external::instantiate_expected_external_provider(external::ANTHROPIC_RUNTIME)
        } else {
            None
        };
        let openai = if self.openai_provider().is_some() {
            external::instantiate_expected_external_provider(external::OPENAI_RUNTIME)
        } else {
            None
        };
        let copilot_api = self
            .copilot_api
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let antigravity_provider = self
            .antigravity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let gemini_provider = self
            .gemini
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let cursor_provider = if self
            .cursor
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
        {
            external::instantiate_expected_external_provider(external::CURSOR_RUNTIME)
        } else {
            None
        };
        let bedrock_provider = if self.bedrock_provider().is_some() {
            Some(Arc::new(bedrock::BedrockProvider::new()))
        } else {
            None
        };
        let openrouter = if self
            .openrouter
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
        {
            external::instantiate_openrouter_runtime(external::OpenRouterRuntimeSpec::Default).ok()
        } else {
            None
        };
        // Muse holds only an in-process session handle, so a fork starts a
        // fresh agent session rather than sharing one.
        let muse = if self.muse_provider().is_some() {
            Some(Arc::new(crate::alphacode_provider_muse::MuseProvider::new()) as Arc<dyn Provider>)
        } else {
            None
        };

        let provider = Self {
            claude: RwLock::new(claude),
            anthropic: RwLock::new(anthropic),
            openai: RwLock::new(openai),
            copilot_api: RwLock::new(copilot_api),
            antigravity: RwLock::new(antigravity_provider),
            gemini: RwLock::new(gemini_provider),
            cursor: RwLock::new(cursor_provider),
            bedrock: RwLock::new(bedrock_provider),
            openrouter: RwLock::new(openrouter),
            muse: RwLock::new(muse),
            openai_compatible_profiles: RwLock::new(HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(active),
            use_claude_cli: self.use_claude_cli,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: self.initial_provider,
            routes_memo: Mutex::new(None),
            post_auth_refreshes_pending: Arc::clone(&self.post_auth_refreshes_pending),
        };

        provider.spawn_anthropic_catalog_refresh_if_needed();
        provider.spawn_openai_catalog_refresh_if_needed();
        let switch_request = self.fork_model_switch_request(active, &current_model);
        let _ = provider.set_model(&switch_request);
        Arc::new(provider)
    }

    fn fork_for_new_session(&self) -> Arc<dyn Provider> {
        // A shared server can outlive config changes made by a model picker in a
        // client process. Ordinary `fork()` intentionally preserves this
        // template's current selection, which is correct for resumed sessions and
        // in-flight helper work but stale for a brand-new session. Reconstruct the
        // orchestrator so the reloadable config cache and current auth state choose
        // the provider/model again.
        let provider = Self::new_fast();

        // An explicit CLI initial provider/model remains the starting selection
        // for new sessions, while each session can switch freely afterward.
        if self.initial_provider.is_some() {
            let active = self.active_provider();
            let current_model = self.model();
            let switch_request = self.fork_model_switch_request(active, &current_model);
            if let Err(error) = provider.set_model(&switch_request) {
                crate::logging::warn(&format!(
                    "Failed to preserve initial provider model '{}' for new session: {}",
                    switch_request, error
                ));
            }
        }

        Arc::new(provider)
    }

    fn native_result_sender(&self) -> Option<NativeToolResultSender> {
        match self.active_provider() {
            // Direct API doesn't use native result sender
            ActiveProvider::Claude => {
                if self.anthropic_provider().is_some() {
                    None
                } else {
                    self.claude_provider()
                        .and_then(|c| c.native_result_sender())
                }
            }
            ActiveProvider::OpenAI => None,
            ActiveProvider::Copilot => None,
            ActiveProvider::Antigravity => None,
            ActiveProvider::Gemini => None,
            ActiveProvider::Cursor => None,
            ActiveProvider::Bedrock => None,
            ActiveProvider::OpenRouter => None,
            ActiveProvider::Muse => None,
        }
    }

    fn switch_active_provider_to(&self, provider: &str) -> Result<()> {
        let target = Self::parse_provider_hint(provider)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider `{}`", provider))?;
        if !self.provider_is_configured(target) {
            anyhow::bail!(
                "Provider `{}` is not configured in this session",
                Self::provider_key(target)
            );
        }
        self.set_active_provider(target);
        self.auto_select_multi_account_for_provider(target);
        Ok(())
    }
}
