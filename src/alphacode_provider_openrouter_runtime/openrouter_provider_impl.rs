use super::openrouter_sse_stream::run_stream_with_retries;
use super::*;
use crate::alphacode_base::provider::{
    ModelCatalogRefreshSummary, summarize_model_catalog_refresh,
};
use crate::alphacode_message_types::MessageSegments;

/// Serialized length of a JSON string, quotes included, counting the
/// escapes `serde_json` emits without allocating the encoded form.
fn serialized_string_len(value: &str) -> usize {
    let mut len = 2usize;
    for byte in value.bytes() {
        len += match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

/// Exact serialized length of a JSON value, computed analytically.
fn serialized_value_len(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number.to_string().len(),
        Value::String(text) => serialized_string_len(text),
        Value::Array(values) => {
            2 + values.iter().map(serialized_value_len).sum::<usize>()
                + values.len().saturating_sub(1)
        }
        Value::Object(fields) => {
            2 + fields
                .iter()
                .map(|(key, value)| serialized_string_len(key) + 1 + serialized_value_len(value))
                .sum::<usize>()
                + fields.len().saturating_sub(1)
        }
    }
}

/// Prompt-token estimate from the already-encoded request body.
///
/// `estimate_chat_request_tokens` re-walks the whole request tree and
/// re-serializes every leaf string to measure it, even though the body
/// was just encoded once for transport. The walk's result equals the
/// body length except that image parts count at a fixed token cost
/// instead of their base64 length, so: start from the body length and
/// adjust only for image objects (found by a node walk that never
/// touches leaf bytes). Fixture-tested for exact equivalence below.
fn estimated_prompt_tokens_from_body(request: &Value, body_len: usize) -> usize {
    fn image_adjustment(value: &Value, adjustment: &mut i128) {
        match value {
            Value::Object(fields)
                if matches!(
                    fields.get("type").and_then(Value::as_str),
                    Some("image_url" | "input_image")
                ) =>
            {
                *adjustment += (crate::alphacode_compaction_core::IMAGE_TOKEN_COST * 4) as i128
                    - serialized_value_len(value) as i128;
            }
            Value::Object(fields) => {
                for value in fields.values() {
                    image_adjustment(value, adjustment);
                }
            }
            Value::Array(values) => {
                for value in values {
                    image_adjustment(value, adjustment);
                }
            }
            _ => {}
        }
    }
    let mut adjustment = 0i128;
    image_adjustment(request, &mut adjustment);
    let estimated_bytes = (body_len as i128 + adjustment).max(0) as usize;
    estimated_bytes / 4
}

/// Shared request construction for `complete` and `complete_segmented`.
///
/// Taking [`MessageSegments`] lets the split-system-prompt path splice
/// dynamic context into the history without deep-cloning it first; the
/// plain `complete` path wraps its slice as borrowed segments, so both
/// entry points build byte-identical requests.
async fn complete_openrouter(
    provider: &OpenRouterProvider,
    segments: MessageSegments<'_>,
    tools: &[ToolDefinition],
    system: &str,
) -> Result<EventStream> {
    let fixed_model = provider.fixed_profile_model();
    let mut model = match fixed_model {
        Some(model) => model.to_owned(),
        None => provider.model.read().await.clone(),
    };
    if provider.profile_id.as_deref()
        == Some(crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID)
    {
        crate::alphacode_provider_metadata::free_pool::ensure_alphacloud_free_access().await?;
    }
    // The free automatic text route can accept the request but ignore its
    // image parts. Choose a live, zero-priced vision+tools route before
    // request serialization; retry/backoff behavior is unchanged.
    if provider.profile_id.as_deref()
        == Some(crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID)
        && segments.iter().any(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::Image { .. }))
        })
    {
        model = crate::alphacode_provider_metadata::free_pool::free_image_model(&provider.api_base)
            .await?;
    }
    let reasoning_effort = provider.reasoning_effort();
    let thinking_override = OpenRouterProvider::thinking_override();
    // Moonshot's dedicated Kimi coding endpoint enables thinking server-side
    // by default and rejects any assistant tool-call message that lacks
    // `reasoning_content`, even though its model id (`kimi-for-coding`) is
    // not a moonshotai/kimi-k2 model and the profile runs without OpenRouter
    // provider features (issue #322). We must attach `reasoning_content` to
    // those messages, but must NOT add the OpenRouter-specific top-level
    // `thinking` field (the endpoint already manages thinking itself), so
    // this is kept separate from `thinking_enabled`.
    let kimi_coding_endpoint = provider.is_kimi_coding_endpoint(&model);
    let thinking_enabled = thinking_override.or_else(|| {
        if OpenRouterProvider::is_kimi_model(&model) {
            Some(true)
        } else {
            None
        }
    });
    let allow_reasoning = (provider.supports_provider_features || kimi_coding_endpoint)
        && thinking_enabled != Some(false);
    let include_reasoning_content = thinking_enabled == Some(true)
        || (allow_reasoning && OpenRouterProvider::is_kimi_model(&model))
        || kimi_coding_endpoint;

    // Some OpenAI-compatible providers (e.g. Mistral) strictly enforce the
    // OpenAI schema and reject the non-standard `reasoning_content` message
    // field and top-level `thinking` request field with a 422 error
    // ("Extra inputs are not permitted"). Suppress both for those endpoints
    // regardless of any thinking override (issue #261).
    let strict_openai_schema = OpenRouterProvider::strict_openai_schema_endpoint(
        provider.profile_id.as_deref(),
        &provider.api_base,
    );
    let allow_reasoning = allow_reasoning && !strict_openai_schema;
    let include_reasoning_content = include_reasoning_content && !strict_openai_schema;
    let allow_image_input = provider.supports_image_input();

    // The one history clone on this path. It serves two owners that
    // both need an owned list: the cache-breakpoint annotation below
    // mutates one message in place, and the Responses fallback context
    // moves the list into the spawned stream task. Dynamic-context
    // insertion no longer clones ahead of this: `segments` borrows the
    // caller's history, so materializing here is the first (and only)
    // deep copy, where the split path used to pay for insertion plus
    // this clone. Removing this last copy needs the fallback context
    // to hold shared/lazy inputs instead of owned Vecs.
    let mut effective_messages: Vec<Message> = segments.into_vec();
    // Cache annotations are an OpenRouter extension, not part of the
    // direct Chat Completions contract. Avoid foreign metadata/disk lookups
    // and unsupported cache_control fields on local and strict endpoints.
    let cache_supported =
        provider.supports_provider_features && provider.model_supports_cache(&model).await;
    let cache_control_added = if cache_supported {
        add_cache_breakpoint(&mut effective_messages)
    } else {
        false
    };

    let api_messages = crate::alphacode_provider_openrouter::request::build_chat_messages(
        &effective_messages,
        system,
        allow_reasoning,
        include_reasoning_content,
        allow_image_input,
    );

    // Build tools in OpenAI format (memoized in the request
    // module; see `build_tools` there for the keying).
    let api_tools: Vec<Value> = crate::alphacode_provider_openrouter::request::build_tools(tools);

    // Build request. Insert the message tree by move: `json!` with a
    // variable value re-clones the whole tree through `to_value`.
    let mut request = {
        let mut object = serde_json::Map::with_capacity(3);
        object.insert("model".to_string(), Value::String(model.clone()));
        object.insert("messages".to_string(), Value::Array(api_messages));
        object.insert("stream".to_string(), Value::Bool(true));
        Value::Object(object)
    };

    // Direct compatible runtimes request streaming usage by default.
    // Some endpoints reject the option outright. Remember that result
    // across rounds, while honoring explicit request-body overrides.
    let stream_usage_support = (!provider.supports_provider_features
        && !provider
            .extra_body
            .as_ref()
            .is_some_and(|extra| extra.contains_key("stream_options")))
    .then(|| Arc::clone(&provider.stream_usage_support));
    if !provider.supports_provider_features
        && stream_usage_support
            .as_ref()
            .is_none_or(|support| support.should_request(&model))
    {
        request["stream_options"] = serde_json::json!({
            "include_usage": true,
        });
    }

    if let Some(max_tokens) = provider.max_tokens {
        request["max_tokens"] = serde_json::json!(max_tokens);
    }

    let mut sent_reasoning_config = false;
    if let Some(effort) = reasoning_effort.as_deref() {
        if provider.supports_deepseek_reasoning_effort() {
            // The `swarm` sentinel maps to the strongest real effort.
            let effort = if crate::alphacode_base::prompt::is_swarm_effort(effort) {
                "max"
            } else {
                effort
            };
            if effort != "none" {
                request["reasoning_effort"] = serde_json::json!(effort);
                sent_reasoning_config = true;
            } else if !strict_openai_schema {
                // "None" must switch thinking off. Leaving the field out hands the
                // choice back to the model, which thinks by default.
                request["thinking"] = serde_json::json!({ "type": "disabled" });
                sent_reasoning_config = true;
            }
        } else if provider.supports_openai_reasoning_effort() {
            // GPT-family models on direct compat gateways (e.g. OpenCode
            // Zen serving gpt-5.3-codex-spark) take the standard OpenAI
            // `reasoning_effort` field with OpenAI's effort vocabulary.
            let effort = if crate::alphacode_base::prompt::is_swarm_effort(effort) {
                "max"
            } else {
                effort
            };
            if effort != "none" {
                request["reasoning_effort"] = serde_json::json!(effort);
                sent_reasoning_config = true;
            }
        } else if OpenRouterProvider::profile_supports_unified_reasoning(
            provider.profile_id.as_deref(),
            provider.send_openrouter_headers,
        ) {
            let effort = if crate::alphacode_base::prompt::is_swarm_effort(effort) {
                "xhigh"
            } else {
                effort
            };
            request["reasoning"] = serde_json::json!({
                "effort": effort,
            });
            sent_reasoning_config = true;
        }
    }

    if !api_tools.is_empty() {
        // Move, don't re-clone the tool-schema tree through `json!`.
        if let Some(object) = request.as_object_mut() {
            object.insert("tools".to_string(), Value::Array(api_tools));
        }
        if provider.profile_id.as_deref() != Some("fpt")
            && !provider.api_base.contains("fptcloud.com")
        {
            request["tool_choice"] = serde_json::json!("auto");
        }
    }

    // Optional thinking override for OpenRouter (provider-specific).
    // Skip for strict OpenAI-schema endpoints (e.g. Mistral) which reject
    // the non-standard top-level `thinking` field with a 422 (issue #261).
    if let Some(enable) = thinking_enabled
        && !sent_reasoning_config
        && !strict_openai_schema
    {
        request["thinking"] = serde_json::json!({
            "type": if enable { "enabled" } else { "disabled" }
        });
    }

    // Add provider routing if configured and supported by backend.
    let mut provider_obj = None;
    if provider.supports_provider_features {
        let routing = provider.effective_routing(&model).await;
        if !routing.is_empty() {
            let mut obj = serde_json::json!({});
            if let Some(ref order) = routing.order {
                obj["order"] = serde_json::json!(order);
            }
            if !routing.allow_fallbacks {
                obj["allow_fallbacks"] = serde_json::json!(false);
            }
            if let Some(ref sort) = routing.sort {
                obj["sort"] = serde_json::json!(sort);
            }
            if let Some(min_tp) = routing.preferred_min_throughput {
                obj["preferred_min_throughput"] = serde_json::json!(min_tp);
            }
            if let Some(max_latency) = routing.preferred_max_latency {
                obj["preferred_max_latency"] = serde_json::json!(max_latency);
            }
            if let Some(max_price) = routing.max_price {
                obj["max_price"] = serde_json::json!(max_price);
            }
            if let Some(require_parameters) = routing.require_parameters {
                obj["require_parameters"] = serde_json::json!(require_parameters);
            }
            provider_obj = Some(obj);
        }
    }

    if cache_control_added && provider.supports_provider_features {
        let mut obj = provider_obj.unwrap_or_else(|| serde_json::json!({}));
        obj["require_parameters"] = serde_json::json!(true);
        provider_obj = Some(obj);
    }

    if let Some(obj) = provider_obj {
        request["provider"] = obj;
    }

    // Merge user-configured extra request-body fields last so they can
    // satisfy non-standard backend requirements (e.g. NVIDIA NIM
    // DeepSeek-V4 `chat_template_kwargs`) and intentionally override any
    // generated field with the same key (issue #341), except for model
    // selection on a fixed-model profile.
    if let Some(extra) = provider.extra_body.as_ref()
        && let Some(request_obj) = request.as_object_mut()
    {
        for (key, value) in extra {
            if fixed_model.is_some() && matches!(key.as_str(), "model" | "models") {
                continue;
            }
            request_obj.insert(key.clone(), value.clone());
        }
    }

    // Encode the body once. The pre-flight guard needs its size, the
    // transport needs its bytes, and a debug fingerprint may need its
    // shape — so measuring with a throwaway serialization and then letting
    // `req.json()` serialize the same tree a second time doubled the
    // per-request CPU on exactly the long sessions where it hurts most.
    crate::alphacode_provider_core::sanitize_wire_value(&mut request);
    let request_body = serde_json::to_vec(&request).context("could not encode chat request")?;

    // Pre-flight context guard: never send a request whose estimated
    // prompt + reserved output exceeds the known server context. Without
    // this, a 11_934-token prompt against an 8_192-token llama-server
    // waits through full local inference only to 400 with
    // `exceed_context_size_error`. Fail fast with actionable diagnostics.
    {
        let context_window = provider.context_window();
        let estimated_prompt = estimated_prompt_tokens_from_body(&request, request_body.len());
        let reserved_output = provider.max_tokens.unwrap_or(2048) as usize;
        if estimated_prompt.saturating_add(reserved_output) > context_window {
            let (system_tokens, conversation_tokens, tools_tokens) =
                super::estimate_chat_request_breakdown(&request);
            let endpoint =
                super::resolve_chat_completions_url(&provider.api_base).unwrap_or_else(|| {
                    format!(
                        "{}/chat/completions",
                        provider.api_base.trim_end_matches('/')
                    )
                });
            anyhow::bail!(
                "OpenAI-compatible request exceeds context\n  endpoint: {}\n  model: {}\n  mode: streaming\n  context_estimate: ~{} prompt tokens + ~{} reserved output = ~{} tokens\n  input_breakdown: system ~{} + conversation ~{} + tools ~{} tokens (rough estimate)\n  context_window: {} tokens\n  timeout: {}s\n{}",
                endpoint,
                model,
                estimated_prompt,
                reserved_output,
                estimated_prompt.saturating_add(reserved_output),
                system_tokens,
                conversation_tokens,
                tools_tokens,
                context_window,
                super::effective_stream_idle_timeout(
                    &provider.api_base,
                    provider.reasoning_effort().as_deref(),
                )
                .as_secs(),
                super::local_endpoint_context_hint(&provider.api_base),
            );
        }
    }

    // Canonical-input fingerprinting is a debugging aid that is off unless an
    // operator turns it on. Building its inputs means deep-cloning every
    // message, the system prompt and the full tool schemas — a copy of the
    // whole prompt per request — so only pay for it when it will be used.
    if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
        let message_items = request
            .get("messages")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        let tools_value = request.get("tools").cloned();
        let system_value = message_items
            .first()
            .filter(|message| message.get("role").and_then(|role| role.as_str()) == Some("system"))
            .cloned();
        let tool_count = tools_value
            .as_ref()
            .and_then(|value| value.as_array())
            .map(|tools| tools.len())
            .unwrap_or(0);
        crate::alphacode_provider_core::fingerprint::log_provider_canonical_input(
            if provider.supports_provider_features {
                "openrouter"
            } else {
                "openai-compatible"
            },
            &model,
            "chat_completions",
            &request,
            &message_items,
            system_value.as_ref(),
            tools_value.as_ref(),
            Some(tool_count),
            &[
                ("cache_supported", cache_supported.to_string()),
                ("cache_control_added", cache_control_added.to_string()),
                ("thinking_enabled", format!("{:?}", thinking_enabled)),
                (
                    "provider_features",
                    provider.supports_provider_features.to_string(),
                ),
            ],
        );
    }

    // OpenRouter uses HTTPS/SSE transport only
    crate::alphacode_base::logging::info(&format!(
        "{} transport: HTTP/SSE; prompt sent as one JSON body ({} bytes); incremental events are response tokens",
        provider.runtime_display_name(),
        request_body.len(),
    ));

    let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(100);
    let client = provider.client.clone();
    let api_base = provider.api_base.clone();
    let auth = provider.auth.clone();
    let send_openrouter_headers = provider.send_openrouter_headers;
    let request_for_retries = request;
    // Kept alongside the chat body so a Responses-only model (e.g.
    // AgentRouter's GPT sol/astra models rejecting /chat/completions with
    // "please use /v1/responses") can be retried on the Responses wire
    // without reverse-engineering the transformed chat JSON. The context
    // owns its inputs because it moves into the spawned stream task,
    // which outlives this call's borrows; the tool definitions are
    // therefore cloned here even though the fallback rarely fires.
    // Deferring that clone until the fallback is actually taken needs
    // the context to hold shared (`Arc`) or lazily rebuilt inputs.
    let responses_fallback = super::openrouter_responses_fallback::ResponsesFallbackContext {
        messages: effective_messages,
        system: system.to_string(),
        tools: tools.to_vec(),
    };
    let model_for_stream = model.clone();
    let provider_pin = Arc::clone(&provider.provider_pin);
    let key_source = provider.stream_key_source();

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
        let consumer_closed = tx.clone();
        tokio::select! {
            biased;
            _ = consumer_closed.closed() => {},
            _ = run_stream_with_retries(
                client,
                api_base,
                auth,
                send_openrouter_headers,
                request_for_retries,
                bytes::Bytes::from(request_body),
                stream_usage_support,
                responses_fallback,
                tx,
                provider_pin,
                model_for_stream,
                key_source,
            ) => {},
        }
    });

    let stream = ReceiverStream::new(rx);
    Ok(Box::pin(stream))
}

#[async_trait]
impl Provider for OpenRouterProvider {
    fn runtime_display_name(&self) -> String {
        OpenRouterProvider::runtime_display_name(self)
    }

    fn supports_provider_routing_features(&self) -> bool {
        OpenRouterProvider::supports_provider_routing_features(self)
    }

    fn direct_openai_compatible_route_parts(&self) -> Option<(String, String, String)> {
        OpenRouterProvider::direct_openai_compatible_route_parts(self)
    }

    fn explicit_provider_pin_for_current_model(&self) -> Option<String> {
        OpenRouterProvider::explicit_provider_pin_for_current_model(self)
    }

    fn maybe_schedule_endpoint_refresh_for_display(
        &self,
        model: &str,
        cache_age_secs: Option<u64>,
        context: &'static str,
    ) -> bool {
        OpenRouterProvider::maybe_schedule_endpoint_refresh_for_display(
            self,
            model,
            cache_age_secs,
            context,
        )
    }

    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        complete_openrouter(self, MessageSegments::borrowed(messages), tools, system).await
    }

    async fn complete_segmented(
        &self,
        segments: MessageSegments<'_>,
        tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        complete_openrouter(self, segments, tools, system).await
    }

    fn name(&self) -> &str {
        "openrouter"
    }

    fn display_name(&self) -> String {
        self.runtime_display_name()
    }

    fn model(&self) -> String {
        if let Some(model) = self.fixed_profile_model() {
            return model.to_owned();
        }
        self.model
            .try_read()
            .map(|m| m.clone())
            .unwrap_or_else(|_| DEFAULT_MODEL.to_string())
    }

    fn supports_image_input(&self) -> bool {
        let raw_model = self.model();
        let model_id = self
            .strip_session_profile_prefix(&raw_model)
            .trim()
            .to_ascii_lowercase();
        if let Some(supports_images) = self.static_image_input_support.get(&model_id) {
            return *supports_images;
        }
        // Aggregator catalogs that publish per-model input modalities decide
        // this precisely; guessing would either send image blocks to a text-only
        // model or hide vision from a multimodal one.
        if let Some(profile_id) = self.profile_id.as_deref()
            && let Some(supports_images) =
                crate::alphacode_base::provider_catalog::openai_compatible_profile_model_supports_image_input(
                    profile_id,
                    &model_id,
                )
        {
            return supports_images;
        }
        if Self::profile_rejects_image_input(self.profile_id.as_deref()) {
            return false;
        }

        // Direct OpenAI-compatible local providers such as Ollama and LM Studio
        // document image content support on /v1/chat/completions. We already
        // serialize image blocks using OpenAI's image_url content-part shape in
        // complete(), so advertise support for direct compatibility profiles.
        // Keep the legacy OpenRouter aggregator behavior unchanged here because
        // image availability is model/provider-route dependent there.
        !self.supports_provider_features
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            anyhow::bail!("OpenRouter/OpenAI-compatible model cannot be empty");
        }
        // Old sessions can still name a retired model on this profile.
        if self.fixed_profile_model().is_some() {
            return Ok(());
        }

        // Session restore persists the model as `<provider-key>:<model>` so the
        // right slot can be reconstructed (see
        // `MultiProvider::model_switch_request_for_session_*`). `MultiProvider`
        // strips this prefix when routing, but the standalone `OpenRouterProvider`
        // used for a named OpenAI-compatible profile does not, so the prefixed
        // string would leak to the upstream API and be rejected as an invalid
        // model id. Normalize the session-routing prefix back to the bare model
        // id here, while leaving built-in routing prefixes (claude:, openai:, ...)
        // untouched so cross-provider switches from a saved session still work.
        let trimmed = self.strip_session_profile_prefix(trimmed);
        let replacement = (trimmed == "alpha")
            .then(|| {
                Self::lmstudio_replacement_for_legacy_default(
                    self.profile_id.as_deref(),
                    &self.api_base,
                )
            })
            .flatten();
        let trimmed = replacement.as_deref().unwrap_or(trimmed);

        let (model_id, provider) = if self.supports_provider_features {
            let (model_id, provider) = parse_model_spec(trimmed);
            let model_id = if provider.is_some() {
                crate::alphacode_base::provider::openrouter_catalog_model_id(&model_id)
                    .unwrap_or(model_id)
            } else {
                model_id
            };
            (model_id, provider)
        } else {
            // Generic OpenAI-compatible backends often use arbitrary model IDs.
            // Only real OpenRouter supports the model@provider pin syntax, so
            // preserve the caller's model string exactly for custom endpoints.
            (trimmed.to_string(), None)
        };
        if let Some(profile_id) = self.profile_id.as_deref()
            && !crate::alphacode_base::provider_catalog::openai_compatible_profile_model_supports_chat(
                profile_id, &model_id,
            )
        {
            anyhow::bail!(
                "Model '{}' is listed by the provider catalog but is not currently usable for chat completions through this direct provider. Choose another model from `/model`.",
                model_id
            );
        }
        if let Ok(mut current) = self.model.try_write() {
            *current = model_id.clone();
        } else {
            return Err(anyhow::anyhow!(
                "Cannot change model while a request is in progress"
            ));
        }

        if self.supports_provider_features {
            if let Some(provider) = provider {
                self.set_explicit_pin(&model_id, provider);
            } else {
                self.clear_pin_if_model_changed(&model_id, true);
            }
        } else {
            self.clear_pin_if_model_changed(&model_id, true);
        }

        let stored_effort = self
            .reasoning_effort
            .try_read()
            .ok()
            .and_then(|effort| effort.clone());
        if let Some(stored_effort) = stored_effort
            && !crate::alphacode_base::prompt::is_swarm_effort(&stored_effort)
            && !self.available_efforts().contains(&stored_effort.as_str())
            && let Ok(mut effort) = self.reasoning_effort.try_write()
        {
            *effort = None;
        }

        Ok(())
    }

    fn reasoning_effort(&self) -> Option<String> {
        if !self.supports_any_reasoning_effort() {
            return None;
        }
        self.reasoning_effort
            .try_read()
            .ok()
            .and_then(|effort| effort.clone())
    }

    fn set_reasoning_effort(&self, effort: &str) -> Result<()> {
        // Graceful degradation for local/plain OpenAI-compatible models
        // (e.g. llama.cpp): they accept no `reasoning_effort` field at all.
        // Rather than failing the turn with "not supported", clear any stored
        // effort and succeed so the user can still chat; `complete()` already
        // omits the parameter when unsupported.
        if !self.supports_any_reasoning_effort() {
            let requested = effort.trim().to_ascii_lowercase();
            if let Ok(mut current) = self.reasoning_effort.try_write() {
                *current = None;
            }
            if !requested.is_empty() && requested != "none" {
                crate::alphacode_base::logging::info(&format!(
                    "Reasoning effort '{}' is not supported by this model/profile; continuing without it.",
                    effort.trim()
                ));
            }
            return Ok(());
        }
        let requested = effort.trim().to_ascii_lowercase();
        let requested = if matches!(requested.as_str(), "default" | "auto") {
            String::new()
        } else {
            requested
        };
        let mut accepted = self.available_efforts().contains(&requested.as_str());
        if !self.supports_deepseek_reasoning_effort()
            && !self.supports_openai_reasoning_effort()
            && requested == "max"
        {
            accepted = true;
        }
        if !requested.is_empty() && !accepted {
            anyhow::bail!(
                "Reasoning effort '{}' is not supported by the current model/profile (available: {})",
                effort,
                self.available_efforts().join(", ")
            );
        }
        let normalized = self.normalize_reasoning_effort_for_self(&requested);
        let mut current = self.reasoning_effort.try_write().map_err(|_| {
            anyhow::anyhow!("Cannot change reasoning effort while a request is in progress")
        })?;
        *current = normalized;
        Ok(())
    }

    fn available_efforts(&self) -> Vec<&'static str> {
        if self.supports_deepseek_reasoning_effort() {
            crate::alphacode_provider_core::DEEPSEEK_SELECTABLE_EFFORTS.to_vec()
        } else if self.supports_openai_reasoning_effort() {
            crate::alphacode_provider_core::OPENAI_SELECTABLE_EFFORTS.to_vec()
        } else if Self::profile_supports_unified_reasoning(
            self.profile_id.as_deref(),
            self.send_openrouter_headers,
        ) {
            crate::alphacode_provider_core::OPENROUTER_SELECTABLE_EFFORTS.to_vec()
        } else {
            vec![]
        }
    }

    fn available_models(&self) -> Vec<&'static str> {
        // OpenRouter models are fetched dynamically from the API.
        // Static list is empty; use available_models_display for cached list.
        vec![]
    }

    fn available_providers_for_model_in_memory(&self, model: &str) -> Vec<String> {
        self.available_providers_for_model_in_memory(model)
    }

    fn available_models_display(&self) -> Vec<String> {
        if let Some(model) = self.fixed_profile_model() {
            return vec![model.to_owned()];
        }
        let finalize = |models: Vec<String>| self.filter_profile_chat_supported_models(models);
        let with_current_model = |mut models: Vec<String>| {
            let current = self.model();
            if !current.trim().is_empty() && !models.iter().any(|model| model == &current) {
                models.insert(0, current);
            }
            models
        };

        let should_merge_static_models = self.should_merge_static_models_with_live_catalog();
        let merge_static_models = |mut models: Vec<String>| {
            // A live LM Studio catalog is authoritative for selectable IDs.
            // Older sessions can still carry the generic profile's alpha
            // default until a model is selected again.
            if crate::provider_catalog::is_lmstudio_api_base(&self.api_base) {
                return models;
            }
            if !should_merge_static_models {
                return with_current_model(models);
            }
            for model in &self.static_models {
                if !model.trim().is_empty() && !models.iter().any(|existing| existing == model) {
                    models.push(model.clone());
                }
            }
            with_current_model(models)
        };

        if !self.supports_model_catalog {
            if !self.static_models.is_empty() {
                return finalize(with_current_model(self.static_models.clone()));
            }
            let model = self.model();
            return finalize(if model.trim().is_empty() {
                Vec::new()
            } else {
                vec![model]
            });
        }

        if let Ok(cache) = self.models_cache.try_read()
            && cache.fetched
            && !cache.models.is_empty()
        {
            if let Some(cache_age) = cache
                .cached_at
                .and_then(|cached_at| current_unix_secs().map(|now| now.saturating_sub(cached_at)))
            {
                self.maybe_schedule_model_catalog_refresh(cache_age, "display memory cache");
            }
            return finalize(merge_static_models(
                cache.models.iter().map(|m| m.id.clone()).collect(),
            ));
        }

        if let Some(cache_entry) = self.load_usable_model_disk_cache_entry() {
            let cache_age = current_unix_secs()
                .map(|now| now.saturating_sub(cache_entry.cached_at))
                .unwrap_or(0);
            if let Ok(mut cache) = self.models_cache.try_write() {
                cache.models = cache_entry.models.clone();
                cache.fetched = true;
                cache.cached_at = Some(cache_entry.cached_at);
            }
            self.maybe_schedule_model_catalog_refresh(cache_age, "display disk cache");
            return finalize(merge_static_models(
                cache_entry.models.into_iter().map(|m| m.id).collect(),
            ));
        }

        // No memory or disk catalog yet. This commonly happens immediately after
        // adding a new OpenAI-compatible endpoint from `/login`: the provider is
        // hot-initialized, but the picker may render before the post-auth
        // prefetch has completed. Make the picker path self-healing by starting
        // the first `/models` fetch here, then return the best immediate
        // fallback. The background refresh publishes ModelsUpdated, which
        // invalidates/reopens the picker with the newly discovered models.
        self.maybe_schedule_model_catalog_refresh(u64::MAX, "display cache miss");

        if !self.static_models.is_empty() {
            return finalize(with_current_model(self.static_models.clone()));
        }

        let model = self.model();
        finalize(if model.trim().is_empty() {
            Vec::new()
        } else {
            vec![model]
        })
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        self.available_models_display()
    }

    fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
        let (provider_label, api_method, detail) = self
            .direct_openai_compatible_route_parts()
            .unwrap_or_else(|| {
                (
                    "OpenRouter".to_string(),
                    "openrouter".to_string(),
                    String::new(),
                )
            });
        // Keep wire ids stable, while showing the server's human-readable
        // names in route details (local servers may expose short aliases).
        let model_names: HashMap<String, String> = self
            .models_cache
            .try_read()
            .ok()
            .filter(|cache| cache.fetched)
            .map(|cache| cache.models.clone())
            .or_else(|| {
                self.load_usable_model_disk_cache_entry()
                    .map(|cache| cache.models)
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|info| !info.name.trim().is_empty() && info.name != info.id)
            .map(|info| (info.id, info.name))
            .collect();
        let live_model_ids = self.cached_live_model_ids_for_display();
        let static_model_ids: HashSet<String> = self.static_models.iter().cloned().collect();
        let is_direct_profile = self.profile_id.is_some();

        self.available_models_display()
            .into_iter()
            .filter(|model| crate::alphacode_base::provider::is_listable_model_name(model))
            .map(|model| {
                let fallback_not_live = is_direct_profile
                    && live_model_ids
                        .as_ref()
                        .map(|live| !live.contains(&model))
                        .unwrap_or_else(|| static_model_ids.contains(&model));
                let route_detail = if fallback_not_live {
                    if detail.trim().is_empty() {
                        "fallback: static provider model list".to_string()
                    } else {
                        format!("{}; fallback: static provider model list", detail)
                    }
                } else {
                    detail.clone()
                };
                let route_detail = if let Some(name) = model_names.get(&model) {
                    format!("Model: {name}; {route_detail}")
                } else {
                    route_detail
                };
                crate::alphacode_provider_core::ModelRoute {
                    model,
                    provider: provider_label.clone(),
                    api_method: api_method.clone(),
                    available: true,
                    detail: route_detail,
                    cheapness: None,
                }
            })
            .collect()
    }

    async fn prefetch_models(&self) -> Result<()> {
        if !self.supports_model_catalog {
            return Ok(());
        }

        let _ = self.fetch_models().await?;
        if self.supports_provider_features {
            // Also prefetch endpoints for the current model so preferred_provider() works immediately.
            let model = self.model();
            if load_endpoints_disk_cache(&model).is_none() {
                let _ = self.fetch_endpoints(&model).await;
            }
        }
        Ok(())
    }

    async fn refresh_model_catalog(&self) -> Result<ModelCatalogRefreshSummary> {
        // Snapshot helpers can schedule a stale/missing catalog refresh. Record
        // this explicit attempt first so they cannot spawn a duplicate fetch.
        if let Ok(mut state) = self.model_catalog_refresh.lock() {
            state.last_attempt_unix = current_unix_secs();
        }
        let before_models = self.available_models_display();
        let before_routes = self.model_routes();

        // Static-route providers (notably AlphaCloud) use a virtual model
        // alias that the gateway resolves automatically. There is no live
        // catalog to refresh, so keep the static route and return immediately
        // instead of probing the endpoint's /models path.
        if !self.supports_model_catalog {
            return Ok(summarize_model_catalog_refresh(
                before_models.clone(),
                before_models,
                before_routes.clone(),
                before_routes,
            ));
        }

        self.refresh_models().await?;

        if self.supports_provider_features {
            // Refreshing the picker must not probe the first 16 catalog rows
            // and every previously cached model. Only the active model needs
            // fresh routing metadata; other models load it when selected.
            let model = self.model();
            if !model.trim().is_empty() {
                let _ = self.refresh_endpoints(&model).await;
            }
        }

        let after_models = self.available_models_display();
        let after_routes = self.model_routes();
        Ok(summarize_model_catalog_refresh(
            before_models,
            after_models,
            before_routes,
            after_routes,
        ))
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn compaction_trigger_tokens(&self) -> Option<usize> {
        // Same id normalization as `context_window`: the runtime model may
        // carry a session-routing prefix or the provider's own namespace.
        let raw_model = self.model();
        let model_id = self.strip_session_profile_prefix(&raw_model);
        let model_id = model_id.strip_prefix("openrouter/").unwrap_or(model_id);
        crate::alphacode_provider_metadata::free_pool::free_model_compaction_trigger(model_id)
    }

    fn preferred_provider(&self) -> Option<String> {
        self.preferred_provider()
    }

    fn context_window(&self) -> usize {
        // Defensive: the runtime model may transiently carry a session-routing
        // `<profile>:<model>` prefix (e.g. right after session restore, before
        // set_model normalizes it). Strip it so the per-model context_window
        // lookups below hit on the bare model id instead of falling through to
        // the (large) provider default and over-budgeting the request. See #403.
        let raw_model = self.model();
        let model_id = self.strip_session_profile_prefix(&raw_model).to_string();
        // A local server's observed runtime window (learned from an explicit
        // context-overflow response) is more authoritative than a catalog's
        // trained-model context length. Catalogs often report the model's
        // maximum even when the server loaded it with a smaller `n_ctx`.
        if !self.supports_provider_features
            && crate::alphacode_base::provider_catalog::openai_compat_base_is_local(&self.api_base)
            && let Some(learned) = super::learned_context_limit(&self.api_base, &model_id)
        {
            return learned;
        }
        // Try cached model data from OpenRouter API
        let cache = self.models_cache.try_read();
        if let Ok(cache) = cache
            && let Some(model) = cache.models.iter().find(|m| m.id == model_id)
            && let Some(ctx) = model.context_length
        {
            return ctx as usize;
        }
        // A background/profile catalog refresh may have already persisted live
        // /models metadata before this provider instance has hydrated its
        // in-memory cache. Use that live catalog context length before falling
        // back to static defaults.
        if let Some(cache_entry) = self.load_usable_model_disk_cache_entry()
            && let Some(model) = cache_entry.models.iter().find(|m| m.id == model_id)
            && let Some(ctx) = model.context_length
        {
            return ctx as usize;
        }
        let normalized_model_id = model_id.trim().to_ascii_lowercase();
        if let Some(limit) = self.static_context_limits.get(&normalized_model_id) {
            return *limit;
        }
        if let Some(profile_id) = self.profile_id.as_deref()
            && let Some(limit) =
                crate::alphacode_base::provider_catalog::openai_compatible_profile_context_limit(
                    profile_id, &model_id,
                )
        {
            return limit;
        }
        if let Some(limit) = crate::alphacode_provider_core::context_limit_for_model_with_provider(
            &model_id,
            Some(self.name()),
        ) {
            // The open-weight family classifier returns the model's *trained*
            // window: 2M for `alpha`/GLM/Kimi style ids, 131072 for
            // qwen3-coder. That is right for a hosted gateway but wrong for a
            // local llama.cpp/Ollama server, where the window is whatever the
            // operator passed to `-c` / OLLAMA_CONTEXT_LENGTH (commonly 4096
            // or 8192) and `/v1/models` never reports it.
            //
            // So for a direct local endpoint without authoritative data, cap
            // the classifier's answer at the conservative local fallback
            // instead of only doing so for absurd >= 1M values. A smaller
            // classifier answer is still respected (the cap is a `min`), so a
            // genuinely small model is unaffected. The bound self-corrects:
            // the first request the server rejects teaches us its real `n_ctx`
            // (see `learned_context_limit`), which then wins outright.
            if !self.supports_provider_features
                && crate::alphacode_base::provider_catalog::openai_compat_base_is_local(
                    &self.api_base,
                )
            {
                return limit.min(super::local_direct_context_fallback());
            }
            return limit;
        }
        if !self.supports_provider_features
            && crate::alphacode_base::provider_catalog::openai_compat_base_is_local(&self.api_base)
        {
            return super::local_direct_context_fallback();
        }
        crate::alphacode_provider_core::DEFAULT_CONTEXT_LIMIT
    }

    fn is_local_endpoint(&self) -> bool {
        !self.supports_provider_features
            && crate::alphacode_base::provider_catalog::openai_compat_base_is_local(&self.api_base)
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            client: self.client.clone(),
            model: Arc::new(RwLock::new(
                self.model.try_read().map(|m| m.clone()).unwrap_or_default(),
            )),
            reasoning_effort: Arc::new(RwLock::new(self.reasoning_effort())),
            api_base: self.api_base.clone(),
            auth: self.auth.clone(),
            supports_provider_features: self.supports_provider_features,
            supports_model_catalog: self.supports_model_catalog,
            profile_id: self.profile_id.clone(),
            reasoning_effort_support: self.reasoning_effort_support,
            max_tokens: self.max_tokens,
            extra_body: self.extra_body.clone(),
            static_models: self.static_models.clone(),
            static_context_limits: self.static_context_limits.clone(),
            static_image_input_support: self.static_image_input_support.clone(),
            send_openrouter_headers: self.send_openrouter_headers,
            models_cache: Arc::clone(&self.models_cache),
            model_fetch_lock: Arc::clone(&self.model_fetch_lock),
            model_catalog_refresh: Arc::clone(&self.model_catalog_refresh),
            provider_routing: Arc::new(RwLock::new(
                self.provider_routing
                    .try_read()
                    .map(|r| r.clone())
                    .unwrap_or_default(),
            )),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::clone(&self.stream_usage_support),
            endpoints_cache: Arc::clone(&self.endpoints_cache),
            endpoint_refresh: Arc::clone(&self.endpoint_refresh),
        })
    }
}

impl OpenRouterProvider {
    fn fixed_profile_model(&self) -> Option<&'static str> {
        (self.profile_id.as_deref()
            == Some(crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID))
        .then(crate::alphacode_provider_metadata::route_cloak::leaked_free_route_default_model)
    }

    /// The disk-cache namespace this provider's *foreground* catalog reads and
    /// writes should use.
    ///
    /// Every `new_named_openai_compatible()` constructor sets the process-global
    /// `ALPHACODE_OPENROUTER_CACHE_NAMESPACE` env var, so with several named
    /// profiles in one process the last one constructed wins and all profiles
    /// collide on a single `<last-profile>_models.json`. The background refresh
    /// path already passes an explicit namespace; the foreground paths did not.
    /// See issue #607.
    ///
    /// Standard/direct OpenRouter and built-in profiles keep the existing
    /// env-var-driven `cache_path()` semantics.
    pub(crate) fn foreground_cache_namespace(&self) -> Option<String> {
        if let Some(profile_id) = &self.profile_id {
            return Some(profile_id.clone());
        }
        // Env-configured endpoints without a named profile otherwise
        // share the single default cache file: alternating endpoints —
        // or rotating the key on a custom endpoint — served or
        // invalidated each other's catalogs. Key those caches by
        // endpoint + credential identity (N-2), using short hashes so
        // no secret material reaches a file name. The standard
        // OpenRouter configuration keeps the shared default namespace
        // its background refresh and picker routes are built around.
        let base = normalize_api_base(&self.api_base)?;
        let standard = normalize_api_base(DEFAULT_API_BASE)?;
        if base == standard {
            return None;
        }
        Some(format!(
            "env-{}-{}",
            super::short_identity_hash(&base),
            self.auth.credential_fingerprint()
        ))
    }

    /// The disk cache entry usable for this provider, i.e. its own namespace
    /// (#607) and a `source_api_base` that matches this endpoint.
    pub(crate) fn load_usable_model_disk_cache_entry(
        &self,
    ) -> Option<crate::alphacode_provider_openrouter::DiskCache> {
        self.load_disk_cache_entry_for_this_profile()
            .filter(|entry| self.model_disk_cache_source_matches(entry))
            .or_else(|| {
                if !crate::provider_catalog::is_lmstudio_api_base(&self.api_base) {
                    return None;
                }
                let profile = openai_compatible_profile_by_id(self.profile_id.as_deref()?)?;
                let mut resolved = resolve_openai_compatible_profile(profile);
                resolved.api_base = self.api_base.clone();
                crate::provider_catalog::cached_catalog_for_resolved_compatible_profile(&resolved)
            })
    }

    /// Load this provider's own model disk cache, ignoring the process-global
    /// namespace env var when the instance already has a profile.
    pub(crate) fn load_disk_cache_entry_for_this_profile(
        &self,
    ) -> Option<crate::alphacode_provider_openrouter::DiskCache> {
        match self.foreground_cache_namespace() {
            Some(namespace) => {
                crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(
                    &namespace,
                )
            }
            None => crate::alphacode_provider_openrouter::load_disk_cache_entry(),
        }
    }

    /// True when this instance was built from a user-declared
    /// `[providers.<name>]` profile in config.toml rather than a built-in
    /// OpenAI-compatible profile (Cerebras, NVIDIA NIM, ...).
    pub(crate) fn is_user_named_profile(&self) -> bool {
        let Some(id) = self.profile_id.as_deref() else {
            return false;
        };
        match crate::alphacode_base::provider_catalog::openai_compatible_profile_by_id(id) {
            // A `[providers.<name>]` block that shadows a built-in profile name
            // but points somewhere else is still a user-declared endpoint, so
            // its explicit model list must be preserved.
            Some(builtin) => normalize_api_base(builtin.api_base)
                .is_some_and(|builtin_base| builtin_base != self.api_base),
            None => true,
        }
    }

    pub(crate) fn should_merge_static_models_with_live_catalog(&self) -> bool {
        // Built-in OpenAI-compatible provider profiles use `static_models` as a
        // startup/pre-catalog fallback so `/model` is useful immediately after
        // login. Once a live `/models` catalog has been fetched, the live catalog
        // is more authoritative for access control. Keeping built-in fallback
        // entries after a successful fetch can advertise preview/stale models that
        // the provider rejects at chat time, which is especially confusing for
        // direct providers such as Cerebras.
        //
        // Preserve static models for OpenRouter itself and for custom/named
        // profiles, where the user supplied the list explicitly and there may be
        // no provider-side catalog contract. A profile id that is not in the
        // built-in OpenAI-compatible catalog comes from a user-declared
        // `[providers.<name>]` block in config.toml, so its
        // `[[providers.<name>.models]]` entries must survive background
        // `/models` catalog refreshes (issue #579).
        self.supports_provider_features || self.profile_id.is_none() || self.is_user_named_profile()
    }
}

#[cfg(test)]
mod catalog_namespace_tests {
    use super::*;

    fn provider(
        api_base: &str,
        auth: ProviderAuth,
        profile_id: Option<&str>,
    ) -> OpenRouterProvider {
        OpenRouterProvider {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new("test-model".to_string())),
            reasoning_effort: Arc::new(RwLock::new(None)),
            api_base: api_base.to_string(),
            auth,
            supports_provider_features: true,
            supports_model_catalog: true,
            profile_id: profile_id.map(str::to_string),
            reasoning_effort_support: None,
            max_tokens: None,
            extra_body: None,
            static_models: Vec::new(),
            static_context_limits: HashMap::new(),
            static_image_input_support: HashMap::new(),
            send_openrouter_headers: true,
            models_cache: Arc::new(RwLock::new(ModelsCache::default())),
            model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
            provider_routing: Arc::new(RwLock::new(ProviderRouting::default())),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::default(),
            endpoints_cache: Arc::new(RwLock::new(EndpointsCache::default())),
            endpoint_refresh: Arc::new(Mutex::new(EndpointRefreshTracker::default())),
        }
    }

    fn bearer(token: &str) -> ProviderAuth {
        ProviderAuth::AuthorizationBearer {
            token: token.to_string(),
            label: "TEST_KEY".to_string(),
        }
    }

    #[test]
    fn groq_catalog_filters_non_chat_models_and_keeps_discovered_chat_ids() {
        let profile = crate::provider_catalog::GROQ_PROFILE;
        let mut groq = provider(profile.api_base, bearer("test"), Some(profile.id));
        groq.supports_provider_features = false;
        groq.set_model("openai/gpt-oss-20b").unwrap();
        let catalog = r#"{"data":[
            {"id":"whisper-large-v3-turbo"},
            {"id":"openai/gpt-oss-20b"},
            {"id":"canopylabs/orpheus-v1-english"},
            {"id":"openai/gpt-oss-120b"},
            {"id":"meta-llama/llama-prompt-guard-2-22m"},
            {"id":"qwen/qwen3.8-27b"},
            {"id":"openai/gpt-oss-safeguard-20b"},
            {"id":"new-vendor/future-chat"}
        ]}"#;
        {
            let mut cache = groq.models_cache.try_write().unwrap();
            cache.models = parse_openai_compatible_models_response(catalog).unwrap();
            cache.fetched = true;
        }
        let expected = [
            "openai/gpt-oss-20b",
            "openai/gpt-oss-120b",
            "qwen/qwen3.8-27b",
            "new-vendor/future-chat",
        ];
        assert_eq!(groq.available_models_for_switching(), expected);
        let routes: Vec<_> = groq.model_routes().into_iter().map(|r| r.model).collect();
        assert_eq!(routes, expected);
        assert_eq!(groq.models_cache.try_read().unwrap().models.len(), 8);
    }

    #[test]
    fn groq_rejects_non_chat_switch_without_changing_the_current_model() {
        let profile = crate::provider_catalog::GROQ_PROFILE;
        let mut groq = provider(profile.api_base, bearer("test"), Some(profile.id));
        groq.supports_provider_features = false;
        groq.set_model("qwen/qwen3.8-27b").unwrap();
        assert!(groq.set_model("whisper-large-v3").is_err());
        assert_eq!(groq.model(), "qwen/qwen3.8-27b");

        let custom = provider("https://example.org/v1", bearer("test"), Some("custom"));
        assert!(custom.set_model("whisper-large-v3").is_ok());
    }

    #[test]
    fn credential_fingerprint_is_stable_secret_free_and_rotation_sensitive() {
        let a = bearer("test-token-alpha");
        let b = bearer("test-token-alpha");
        let rotated = bearer("test-token-beta");
        assert_eq!(a.credential_fingerprint(), b.credential_fingerprint());
        assert_ne!(
            a.credential_fingerprint(),
            rotated.credential_fingerprint(),
            "rotating the key must change the cache identity"
        );
        assert!(
            !a.credential_fingerprint().contains("test-token"),
            "the fingerprint must never contain secret material"
        );
    }

    #[test]
    fn namespace_keys_custom_endpoints_by_credential_identity() {
        // N-2: two keys on the same custom endpoint get different
        // catalog caches; the same key keeps the same cache.
        let one = provider("https://nim.example.com/v1", bearer("key-one"), None);
        let two = provider("https://nim.example.com/v1", bearer("key-two"), None);
        let one_again = provider("https://nim.example.com/v1", bearer("key-one"), None);
        let ns_one = one.foreground_cache_namespace();
        assert!(ns_one.is_some());
        assert_ne!(ns_one, two.foreground_cache_namespace());
        assert_eq!(ns_one, one_again.foreground_cache_namespace());
    }

    /// The body-length estimate must equal the tree-walking estimate
    /// exactly, including image parts (fixed cost), escapes, numbers,
    /// and nested extra fields.
    #[test]
    fn body_length_estimate_matches_tree_walk_estimate() {
        let fixtures = [
            serde_json::json!({"model": "m", "messages": [], "stream": true}),
            serde_json::json!({
                "model": "m",
                "messages": [
                    {"role": "system", "content": "sys \"quoted\" \\ path\nline"},
                    {"role": "user", "content": [
                        {"type": "text", "text": "hello"},
                        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", "A".repeat(8192))}},
                    ]},
                    {"role": "tool", "tool_call_id": "t1", "content": "x".repeat(5000)},
                ],
                "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object", "properties": {"n": {"type": "number", "default": 1.5e10}}}}}],
                "temperature": 0.7,
                "max_tokens": 2048,
                "nested": {"image": {"type": "input_image", "image_url": "data:,".to_string() + &"B".repeat(100)}},
                "flags": [true, false, null],
            }),
            serde_json::json!({"messages": [{"role": "user", "content": [{"type": "image_url", "image_url": {"url": "tiny"}}]}]}),
        ];
        for fixture in &fixtures {
            let body = serde_json::to_vec(fixture).unwrap();
            assert_eq!(
                estimated_prompt_tokens_from_body(fixture, body.len()),
                super::super::estimate_chat_request_tokens(fixture),
            );
            // The analytic length must match the real encoding too.
            assert_eq!(serialized_value_len(fixture), body.len());
        }
    }

    #[test]
    fn namespace_preserves_standard_and_profile_behavior() {
        // Standard OpenRouter keeps the shared default namespace.
        let standard = provider(DEFAULT_API_BASE, bearer("key-one"), None);
        assert_eq!(standard.foreground_cache_namespace(), None);
        // A named profile keeps its profile namespace.
        let profiled = provider(
            "https://nim.example.com/v1",
            bearer("key-one"),
            Some("mynvidia"),
        );
        assert_eq!(
            profiled.foreground_cache_namespace(),
            Some("mynvidia".to_string())
        );
    }
}
