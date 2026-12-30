//! Provider interface.
use super::*;

#[async_trait]
impl Provider for AnthropicProvider {
    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let (token, is_oauth) = self.get_access_token().await?;
        let model = self
            .model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let api_model = strip_1m_suffix(&model).to_string();

        // Format request
        let api_messages = self.format_messages(messages, is_oauth);
        let api_tools = self.format_tools(tools, is_oauth);
        let (thinking, output_config, temperature) =
            self.build_reasoning_request_parts(&model, is_oauth);

        let request = ApiRequest {
            model: api_model,
            max_tokens: self.max_tokens_for(&model),
            system: build_system_param(system, is_oauth),
            messages: SharedApiMessages::new(format_messages_with_identity(api_messages, is_oauth)),
            tools: if api_tools.is_empty() {
                None
            } else {
                Some(api_tools)
            },
            metadata: if is_oauth {
                Some(oauth_request_metadata(&self.oauth_session_id))
            } else {
                None
            },
            thinking,
            output_config,
            temperature,
            service_tier: self.current_service_tier_for_model(&model),
            stream: true,
        };

        log_anthropic_canonical_input(&model, "anthropic_messages", &request, is_oauth, false);

        crate::alphacode_base::logging::info(&format!(
            "Anthropic transport: HTTPS SSE stream (oauth={})",
            is_oauth
        ));

        // Create channel for streaming events
        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(100);

        // Clone what we need for the async task
        let client = self.client.clone();
        let credentials = Arc::clone(&self.credentials);
        let oauth_session_id = self.oauth_session_id.clone();
        let model_state = Arc::clone(&self.model);

        // Spawn task to handle streaming with retry logic.
        // This includes forced OAuth refresh on auth failures.
        let cancelled = tx.clone();
        crate::alphacode_provider_core::request_audit::spawn_stream(cancelled, async move {
            if tx
                .send(Ok(StreamEvent::ConnectionType {
                    connection: "https/sse".to_string(),
                }))
                .await
                .is_err()
            {
                return;
            }
            run_stream_with_retries(
                client,
                token,
                is_oauth,
                request,
                tx,
                credentials,
                model,
                oauth_session_id,
                model_state,
            )
            .await;
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn model(&self) -> String {
        self.model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn credential_mode(&self) -> crate::alphacode_provider_core::CredentialMode {
        self.credential_mode_snapshot()
    }

    fn set_credential_mode(
        &self,
        mode: crate::alphacode_provider_core::CredentialMode,
    ) -> Result<()> {
        AnthropicProvider::set_credential_mode(self, mode)
    }

    fn set_model(&self, model: &str) -> Result<()> {
        // Native-1M models (Opus 4.8/4.7) no longer carry a redundant `[1m]`
        // alias. Gracefully migrate a stale `<model>[1m]` id (from old config or
        // a restored session) to its canonical form, since the suffix is a no-op
        // for these models.
        let model: &str = if is_1m_model(model)
            && matches!(
                crate::alphacode_provider_core::anthropic_context_mode(model),
                crate::alphacode_provider_core::AnthropicContextMode::Native1M
            ) {
            strip_1m_suffix(model)
        } else {
            model
        };
        // Allow custom model names (e.g. from --model or manual entry).
        // Warn instead of error so users can try models not yet in the known list.
        if !crate::alphacode_base::provider::known_anthropic_model_ids()
            .iter()
            .any(|known| known == model)
        {
            crate::alphacode_logging::warn(&format!(
                "Model '{}' is not in the known Anthropic model list; it may not work. \
                 Use /model to choose from available models if needed.",
                model,
            ));
        }
        *self
            .model
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = model.to_string();
        match self.reasoning_effort.write() {
            Ok(mut guard) => {
                if let Some(current) = guard.clone() {
                    *guard = Some(Self::store_effort_for_model(model, &current));
                }
            }
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                if let Some(current) = guard.clone() {
                    *guard = Some(Self::store_effort_for_model(model, &current));
                }
            }
        }
        Ok(())
    }

    fn available_models(&self) -> Vec<&'static str> {
        AVAILABLE_MODELS.to_vec()
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        crate::alphacode_base::provider::cached_anthropic_model_ids()
            .unwrap_or_else(crate::alphacode_base::provider::known_anthropic_model_ids)
    }

    fn available_models_display(&self) -> Vec<String> {
        self.available_models_for_switching()
    }

    fn reasoning_effort(&self) -> Option<String> {
        let model = self.model();
        if !Self::model_supports_reasoning_effort(&model) {
            return None;
        }
        // Surface the *effective* effort so the UI/status reflects the Opus
        // default (e.g. `xhigh`) when the user has not picked one explicitly.
        self.effort_for_model(&model)
    }

    fn set_reasoning_effort(&self, effort: &str) -> Result<()> {
        let requested = effort.trim().to_ascii_lowercase();
        if !requested.is_empty()
            && !matches!(
                requested.as_str(),
                "default"
                    | "auto"
                    | "off"
                    | "disabled"
                    | "none"
                    | "low"
                    | "medium"
                    | "high"
                    | "xhigh"
                    | "max"
                    | "swarm"
                    | "swarm-deep"
            )
        {
            anyhow::bail!(
                "Unsupported Anthropic reasoning effort '{}'; expected none|low|medium|high|xhigh|max|swarm|swarm-deep",
                effort
            );
        }
        let normalized = Self::normalize_reasoning_effort(effort);
        let model = self.model();
        if normalized.is_some() && !Self::model_supports_reasoning_effort(&model) {
            anyhow::bail!(
                "Reasoning effort is only supported for Claude 3.7 reasoning models and Claude 4.5+ models that expose Anthropic thinking/output_config"
            );
        }
        if normalized.as_deref() == Some("xhigh") && !Self::model_supports_xhigh_effort(&model) {
            anyhow::bail!(
                "Anthropic xhigh effort is not supported by this model (available on Opus 4.7+, Sonnet 5+, and Fable 5+)"
            );
        }
        let normalized = normalized.map(|effort| Self::store_effort_for_model(&model, &effort));
        match self.reasoning_effort.write() {
            Ok(mut guard) => {
                *guard = normalized;
                Ok(())
            }
            Err(poisoned) => {
                *poisoned.into_inner() = normalized;
                Ok(())
            }
        }
    }

    fn available_efforts(&self) -> Vec<&'static str> {
        let model = self.model();
        if !Self::model_supports_reasoning_effort(&model) {
            return vec![];
        }
        let mut efforts = vec!["none", "low", "medium", "high"];
        if Self::model_supports_xhigh_effort(&model) {
            efforts.push("xhigh");
        }
        if Self::model_supports_max_effort(&model) {
            efforts.push("max");
        }
        efforts.extend(["swarm", "swarm-deep"]);
        efforts
    }

    fn service_tier(&self) -> Option<String> {
        match self
            .current_service_tier_for_model(&self.model())
            .as_deref()
        {
            Some("auto") => Some("priority".to_string()),
            _ => None,
        }
    }

    fn set_service_tier(&self, service_tier: &str) -> Result<()> {
        let normalized = Self::normalize_service_tier(service_tier)?;
        if normalized.as_deref() == Some("auto")
            && !Self::model_supports_priority_service_tier(&self.model())
        {
            anyhow::bail!("Anthropic priority fast tier is only supported for Claude Opus 4.8");
        }
        *self
            .service_tier
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = normalized;
        Ok(())
    }

    fn available_service_tiers(&self) -> Vec<&'static str> {
        if Self::model_supports_priority_service_tier(&self.model()) {
            vec!["off", "priority"]
        } else {
            vec![]
        }
    }

    async fn prefetch_models(&self) -> Result<()> {
        let (token, is_oauth) = self.get_access_token().await?;
        if token.trim().is_empty() {
            return Ok(());
        }

        let catalog = if is_oauth {
            match crate::alphacode_base::provider::fetch_anthropic_model_catalog_oauth(&token).await
            {
                Ok(catalog) => Ok(catalog),
                Err(err) if is_oauth_catalog_auth_error(&err.to_string()) => {
                    crate::alphacode_base::logging::info(
                        "Anthropic OAuth model catalog auth failed; forcing token refresh and retrying...",
                    );
                    let refreshed_token =
                        force_refresh_oauth_token(Arc::clone(&self.credentials)).await?;
                    crate::alphacode_base::provider::fetch_anthropic_model_catalog_oauth(
                        &refreshed_token,
                    )
                    .await
                }
                Err(err) => Err(err),
            }
        } else {
            crate::alphacode_base::provider::fetch_anthropic_model_catalog(&token).await
        };
        let catalog = match catalog {
            Ok(catalog) => catalog,
            Err(err) => {
                let credential_label = if is_oauth { "OAuth" } else { "API key" };
                crate::alphacode_base::logging::warn(&format!(
                    "Anthropic {credential_label} model catalog refresh failed; keeping fallback list: {}",
                    err
                ));
                return Ok(());
            }
        };
        crate::alphacode_base::provider::persist_anthropic_model_catalog(&catalog);
        if !catalog.context_limits.is_empty() {
            crate::alphacode_base::provider::populate_context_limits(catalog.context_limits);
        }
        if !catalog.available_models.is_empty() {
            crate::alphacode_base::provider::populate_anthropic_models(catalog.available_models);
        }
        Ok(())
    }

    fn name(&self) -> &'static str {
        "anthropic"
    }

    fn context_window(&self) -> usize {
        context_window::resolve(&self.model())
    }

    fn supports_image_input(&self) -> bool {
        true
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            client: self.client.clone(),
            model: Arc::new(std::sync::RwLock::new(
                self.model
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
            )),
            reasoning_effort: Arc::new(std::sync::RwLock::new(self.stored_reasoning_effort())),
            service_tier: Arc::new(std::sync::RwLock::new(self.service_tier())),
            credentials: Arc::new(RwLock::new(None)),
            credential_mode: Arc::clone(&self.credential_mode),
            max_tokens_override: self.max_tokens_override,
            oauth_session_id: self.oauth_session_id.clone(),
        })
    }

    async fn invalidate_credentials(&self) {
        let mut cached = self.credentials.write().await;
        *cached = None;
    }

    fn native_result_sender(&self) -> Option<NativeToolResultSender> {
        None // Direct API doesn't use native tool bridge
    }

    /// Split system prompt completion for better cache efficiency.
    ///
    /// Cache-prefix contract (see `SplitSystemPrompt`): the static
    /// part is the only system content, and the dynamic part is
    /// spliced into the message list after the latest fresh user
    /// turn — exactly the default `complete_split` semantics every
    /// other adapter gets. This override used to put the dynamic
    /// part in a system block before the messages instead: the
    /// static breakpoint still hit, but every volatile change
    /// (evidence counters, reminders) sat ahead of the whole
    /// conversation, invalidating the message-cache breakpoints
    /// behind it on every iteration. `format_messages` merges the
    /// spliced user reminder with its neighbours, so role
    /// alternation and tool_result contiguity are preserved.
    async fn complete_split(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let (token, is_oauth) = self.get_access_token().await?;
        let model = self
            .model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let api_model = strip_1m_suffix(&model).to_string();

        // Format request. Dynamic context rides in the messages
        // (after the history prefix), never in a system block.
        let spliced = crate::alphacode_message_types::messages_with_dynamic_system_context_cow(
            messages,
            system_dynamic,
        );
        let api_messages = self.format_messages(&spliced, is_oauth);
        let api_tools = self.format_tools(tools, is_oauth);
        let (thinking, output_config, temperature) =
            self.build_reasoning_request_parts(&model, is_oauth);

        let request = ApiRequest {
            model: api_model,
            max_tokens: self.max_tokens_for(&model),
            system: build_system_param_split(system_static, "", is_oauth),
            messages: SharedApiMessages::new(format_messages_with_identity(api_messages, is_oauth)),
            tools: if api_tools.is_empty() {
                None
            } else {
                Some(api_tools)
            },
            metadata: if is_oauth {
                Some(oauth_request_metadata(&self.oauth_session_id))
            } else {
                None
            },
            thinking,
            output_config,
            temperature,
            service_tier: self.current_service_tier_for_model(&model),
            stream: true,
        };

        log_anthropic_canonical_input(&model, "anthropic_messages_split", &request, is_oauth, true);

        crate::alphacode_base::logging::info(&format!(
            "Anthropic transport: HTTPS SSE split stream (oauth={})",
            is_oauth
        ));

        // Create channel for streaming events
        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(100);

        // Clone what we need for the async task
        let client = self.client.clone();
        let credentials = Arc::clone(&self.credentials);
        let oauth_session_id = self.oauth_session_id.clone();
        let model_state = Arc::clone(&self.model);

        // Spawn task to handle streaming with retry logic
        let cancelled = tx.clone();
        crate::alphacode_provider_core::request_audit::spawn_stream(cancelled, async move {
            if tx
                .send(Ok(StreamEvent::ConnectionType {
                    connection: "https/sse".to_string(),
                }))
                .await
                .is_err()
            {
                return;
            }
            run_stream_with_retries(
                client,
                token,
                is_oauth,
                request,
                tx,
                credentials,
                model,
                oauth_session_id,
                model_state,
            )
            .await;
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }
}
