//! Provider interface.
use super::*;

#[async_trait]
impl Provider for BedrockProvider {
    #[cfg(feature = "aws-sdk")]
    async fn complete(
        &self,
        messages: &[JMessage],
        tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Self::validate_credentials_if_requested().await?;
        let model = self.model();
        let info = Self::model_info(&model);
        let request_messages = Self::to_bedrock_messages(messages, info.supports_vision)?;
        let tool_config = if info.supports_tools {
            Self::tool_config(tools)
        } else {
            None
        };
        let inference_config = Self::inference_config();
        let system_blocks = if system.trim().is_empty() {
            None
        } else {
            Some(vec![SystemContentBlock::Text(
                crate::alphacode_provider_core::sanitize_wire_text(system).into_owned(),
            )])
        };
        if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
            let message_items = serde_json::to_value(messages)
                .ok()
                .and_then(|value| value.as_array().cloned())
                .unwrap_or_default();
            let system_value =
                (!system.trim().is_empty()).then(|| Value::String(system.to_string()));
            let tools_value = if info.supports_tools && !tools.is_empty() {
                serde_json::to_value(tools).ok()
            } else {
                None
            };
            let payload = json!({
                "model": &model,
                "system": system_value.as_ref(),
                "messages": &message_items,
                "tools": tools_value.as_ref(),
                "supports_tools": info.supports_tools,
                "supports_vision": info.supports_vision,
                "inference_config_present": inference_config.is_some(),
            });
            crate::alphacode_provider_core::log_provider_canonical_input(
                "bedrock",
                &model,
                "bedrock_converse_logical",
                &payload,
                &message_items,
                system_value.as_ref(),
                tools_value.as_ref(),
                Some(if info.supports_tools { tools.len() } else { 0 }),
                &[
                    ("supports_tools", info.supports_tools.to_string()),
                    ("supports_vision", info.supports_vision.to_string()),
                    (
                        "inference_config_present",
                        inference_config.is_some().to_string(),
                    ),
                ],
            );
        }
        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(64);
        tokio::spawn(async move {
            let key_count = if Self::configured_bearer_token_for_runtime().is_some() {
                crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                    API_KEY_ENV,
                    ENV_FILE,
                )
                .len()
            } else {
                0
            };
            let max_attempts =
                crate::alphacode_provider_core::retry::stream_max_attempts().max(key_count as u32);
            let mut resp = None;
            let mut last_error = None;
            for attempt in 0..max_attempts {
                let attempt_bearer = Self::configured_bearer_token_for_runtime();
                let client = Self::runtime_client_with_bearer_token(attempt_bearer.clone()).await;
                let mut req = client
                    .converse_stream()
                    .model_id(model.clone())
                    .set_messages(Some(request_messages.clone()));
                if let Some(system_blocks) = system_blocks.clone() {
                    req = req.set_system(Some(system_blocks));
                }
                if let Some(tool_config) = tool_config.clone() {
                    req = req.tool_config(tool_config);
                }
                if let Some(inference_config) = inference_config.clone() {
                    req = req.inference_config(inference_config);
                }
                match req.send().await {
                    Ok(response) => {
                        resp = Some(response);
                        break;
                    }
                    Err(err) => {
                        let raw = Self::sdk_error_message(&err);
                        let lower = raw.to_ascii_lowercase();
                        let hard_quota =
                            crate::alphacode_provider_core::retry::is_hard_quota_error(&lower)
                                || lower.contains("throttl")
                                || lower.contains("too many requests")
                                || lower.contains("quota exceeded");
                        let retryable =
                            crate::alphacode_provider_core::is_transient_transport_error(&lower)
                                || lower.contains("service unavailable")
                                || lower.contains("internal server error")
                                || lower.contains("gateway timeout");
                        let next = if attempt_bearer.is_some()
                            && (hard_quota || retryable)
                            && attempt + 1 < max_attempts
                        {
                            if hard_quota {
                                crate::alphacode_provider_env::note_api_key_quota_error_for_key(
                                    API_KEY_ENV,
                                    ENV_FILE,
                                    attempt_bearer.as_deref().unwrap_or_default(),
                                    None,
                                )
                            } else {
                                crate::alphacode_provider_env::note_api_key_transient_error_for_key(
                                    API_KEY_ENV,
                                    ENV_FILE,
                                    attempt_bearer.as_deref().unwrap_or_default(),
                                    None,
                                )
                            }
                        } else {
                            None
                        };
                        if let Some(next) = next {
                            let keys =
                                crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                                    API_KEY_ENV,
                                    ENV_FILE,
                                );
                            if next < keys.len() {
                                crate::alphacode_logging::info(
                                    "Bedrock bearer credential failed before stream output; retrying with another configured API key",
                                );
                                last_error = Some(raw);
                                continue;
                            }
                        }
                        last_error = Some(raw);
                        break;
                    }
                }
            }
            let Some(resp) = resp else {
                let raw = last_error.unwrap_or_else(|| "Bedrock request failed".to_string());
                let _ = tx
                    .send(Err(anyhow::anyhow!(Self::classify_error_message(&raw))))
                    .await;
                return;
            };
            let mut stream = resp.stream;
            let mut current_tool: Option<(String, String, String)> = None;
            loop {
                match stream.recv().await {
                    Ok(Some(event)) => match event {
                        ConverseStreamOutput::ContentBlockStart(start) => {
                            if let Some(ContentBlockStart::ToolUse(tool)) = start.start {
                                let id = tool.tool_use_id().to_string();
                                let name = tool.name().to_string();
                                current_tool = Some((id.clone(), name.clone(), String::new()));
                                if tx
                                    .send(Ok(StreamEvent::ToolUseStart { id, name }))
                                    .await
                                    .is_err()
                                {
                                    crate::logging::warn(
                                        "[bedrock] stream receiver dropped during ToolUseStart",
                                    );
                                    return;
                                }
                            }
                        }
                        ConverseStreamOutput::ContentBlockDelta(delta) => {
                            if let Some(d) = delta.delta {
                                match d {
                                    ContentBlockDelta::Text(text) => {
                                        if tx.send(Ok(StreamEvent::TextDelta(text))).await.is_err()
                                        {
                                            crate::logging::warn(
                                                "[bedrock] stream receiver dropped during TextDelta",
                                            );
                                            return;
                                        }
                                    }
                                    ContentBlockDelta::ToolUse(tool_delta) => {
                                        let input = tool_delta.input();
                                        if !input.is_empty() {
                                            if let Some((_, _, buf)) = current_tool.as_mut() {
                                                buf.push_str(input);
                                            }
                                            if tx
                                                .send(Ok(StreamEvent::ToolInputDelta(
                                                    input.to_string(),
                                                )))
                                                .await
                                                .is_err()
                                            {
                                                crate::logging::warn(
                                                    "[bedrock] stream receiver dropped during ToolInputDelta",
                                                );
                                                return;
                                            }
                                        }
                                    }
                                    ContentBlockDelta::ReasoningContent(
                                        ReasoningContentBlockDelta::Text(text),
                                    ) => {
                                        if tx
                                            .send(Ok(StreamEvent::ThinkingDelta(text)))
                                            .await
                                            .is_err()
                                        {
                                            crate::logging::warn(
                                                "[bedrock] stream receiver dropped during ThinkingDelta",
                                            );
                                            return;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        ConverseStreamOutput::ContentBlockStop(_) => {
                            if current_tool.take().is_some()
                                && tx.send(Ok(StreamEvent::ToolUseEnd)).await.is_err()
                            {
                                crate::logging::warn(
                                    "[bedrock] stream receiver dropped during ToolUseEnd",
                                );
                                return;
                            }
                        }
                        ConverseStreamOutput::MessageStop(stop) => {
                            let reason = Some(format!("{:?}", stop.stop_reason()));
                            if tx
                                .send(Ok(StreamEvent::MessageEnd {
                                    stop_reason: reason,
                                }))
                                .await
                                .is_err()
                            {
                                crate::logging::warn(
                                    "[bedrock] stream receiver dropped during MessageEnd",
                                );
                                return;
                            }
                        }
                        ConverseStreamOutput::Metadata(meta) => {
                            if let Some(usage) = meta.usage() {
                                let _ = tx
                                    .send(Ok(StreamEvent::TokenUsage {
                                        input_tokens: Some(usage.input_tokens() as u64),
                                        output_tokens: Some(usage.output_tokens() as u64),
                                        cache_read_input_tokens: None,
                                        cache_creation_input_tokens: None,
                                    }))
                                    .await;
                            }
                        }
                        _ => {}
                    },
                    Ok(None) => break,
                    Err(err) => {
                        let _ = tx
                            .send(Err(anyhow::anyhow!(Self::classify_error_message(
                                &Self::sdk_error_message(&err)
                            ))))
                            .await;
                        break;
                    }
                }
            }
        });
        Ok(Box::pin(ReceiverStream::new(rx))
            as Pin<
                Box<dyn futures::Stream<Item = Result<StreamEvent>> + Send>,
            >)
    }

    #[cfg(not(feature = "aws-sdk"))]
    async fn complete(
        &self,
        _messages: &[JMessage],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!(NO_AWS_SDK_SUPPORT))
    }

    fn name(&self) -> &str {
        "bedrock"
    }

    fn model(&self) -> String {
        self.model.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn supports_image_input(&self) -> bool {
        Self::model_info(&self.model()).supports_vision
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let model = model.trim();
        let model = self
            .profile_route_for_model(model)
            .unwrap_or_else(|| model.to_string());
        *self.model.write().unwrap_or_else(|p| p.into_inner()) = model;
        Ok(())
    }

    fn available_models(&self) -> Vec<&'static str> {
        Self::known_models()
    }

    fn available_models_display(&self) -> Vec<String> {
        self.all_display_models()
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        self.all_display_models()
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        let legacy_models = self
            .legacy_models
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let profile_required_models = self
            .profile_required_models
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        self.all_display_models()
            .into_iter()
            .map(|model| {
                let info = Self::model_info(&model);
                let is_legacy = legacy_models.contains(&model);
                let profile_foundation = Self::foundation_model_id_from_profile_id(&model);
                let missing_required_profile = profile_foundation.is_none()
                    && profile_required_models.contains(&model)
                    && self.profile_route_for_model(&model).is_none();
                let mut features = Vec::new();
                if info.supports_tools {
                    features.push("tools");
                } else {
                    features.push("no tools");
                }
                if info.supports_vision {
                    features.push("vision");
                }
                if info.supports_reasoning {
                    features.push("reasoning");
                }
                ModelRoute {
                    model: model.clone(),
                    provider: "AWS Bedrock".to_string(),
                    api_method: "bedrock".to_string(),
                    available: !is_legacy && !missing_required_profile,
                    detail: if is_legacy {
                        "legacy Bedrock model; choose an active model or inference profile"
                            .to_string()
                    } else if missing_required_profile {
                        "requires an inference profile; run /refresh-model-list or allow bedrock:ListInferenceProfiles"
                            .to_string()
                    } else {
                        let mut parts = Vec::new();
                        if let Some(foundation) = profile_foundation {
                            parts.push(format!("inference profile for {}", foundation));
                        }
                        parts.push(format!("context ~{} tokens", info.context_tokens));
                        parts.push(format!("max output ~{}", info.max_output_tokens));
                        parts.push(features.join(", "));
                        format!(
                            "ConverseStream · {}",
                            parts
                                .into_iter()
                                .filter(|part| !part.trim().is_empty())
                                .collect::<Vec<_>>()
                                .join(" · ")
                        )
                    },
                    cheapness: Self::route_pricing(&model),
                }
            })
            .collect()
    }

    #[cfg(feature = "aws-sdk")]
    async fn prefetch_models(&self) -> Result<()> {
        self.refresh_catalog().await.map(|_| ())
    }

    #[cfg(not(feature = "aws-sdk"))]
    async fn prefetch_models(&self) -> Result<()> {
        // No live catalog without the AWS SDK; cached/known models still work.
        Ok(())
    }

    #[cfg(feature = "aws-sdk")]
    async fn refresh_model_catalog(&self) -> Result<ModelCatalogRefreshSummary> {
        let before_models = self.available_models_display();
        let before_routes = self.model_routes();
        self.refresh_catalog().await?;
        let after_models = self.available_models_display();
        let after_routes = self.model_routes();
        Ok(summarize_model_catalog_refresh(
            before_models,
            after_models,
            before_routes,
            after_routes,
        ))
    }

    #[cfg(not(feature = "aws-sdk"))]
    async fn refresh_model_catalog(&self) -> Result<ModelCatalogRefreshSummary> {
        Err(anyhow::anyhow!(NO_AWS_SDK_SUPPORT))
    }

    fn context_window(&self) -> usize {
        Self::model_info(&self.model()).context_tokens
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn uses_alphacode_compaction(&self) -> bool {
        true
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            model: Arc::new(RwLock::new(self.model())),
            fetched_models: self.fetched_models.clone(),
            fetched_inference_profiles: self.fetched_inference_profiles.clone(),
            profile_required_models: self.profile_required_models.clone(),
            inference_profile_routes: self.inference_profile_routes.clone(),
            legacy_models: self.legacy_models.clone(),
        })
    }
}
