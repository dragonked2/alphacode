//! Catalog discovery.
use super::*;

pub(super) async fn fetch_models_from_api(
    client: Client,
    api_base: String,
    auth: ProviderAuth,
    models_cache: Arc<RwLock<ModelsCache>>,
    cache_namespace: Option<String>,
) -> Result<Vec<ModelInfo>> {
    let result = fetch_models_from_api_inner(
        client,
        api_base,
        auth,
        Arc::clone(&models_cache),
        cache_namespace,
    )
    .await;
    models_cache.write().await.last_failure_at =
        result.as_ref().err().map(|_| std::time::Instant::now());
    result
}

pub(super) async fn fetch_models_from_api_inner(
    client: Client,
    api_base: String,
    auth: ProviderAuth,
    models_cache: Arc<RwLock<ModelsCache>>,
    cache_namespace: Option<String>,
) -> Result<Vec<ModelInfo>> {
    // Tolerant to bare roots (`http://127.0.0.1:8080`) and versioned bases
    // (`.../v1`): both resolve to `.../v1/models` without ever producing
    // `/v1/v1/models`. Custom prefixes (`/api/v3`, ...) are preserved.
    let url = openai_compat_models_url(&api_base).ok_or_else(|| {
        anyhow::anyhow!(
            "OpenAI-compatible model catalog request failed\n  endpoint: invalid base '{}'\n  auth: {}\nHint: use http(s)://host:port with optional /v1 suffix.",
            api_base,
            auth.label()
        )
    })?;
    let request = apply_opencode_provider_headers(
        apply_agentrouter_client_headers(
            apply_kimi_coding_agent_headers(client.get(&url), &api_base, None),
            &api_base,
        ),
        &api_base,
    );
    let response = send_with_optional_local_auth_fallback(request, &auth, &api_base, false)
        .await
        .with_context(|| {
            format!(
                "Failed to send OpenAI-compatible model catalog request\n  endpoint: {}\n  auth: {}\nHint: check network connectivity, DNS/TLS, and that the base URL includes the API version (usually /v1).",
                url,
                auth.label()
            )
        })?;

    if !response.status().is_success() {
        let status = response.status();
        let body = crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
        anyhow::bail!(
            "OpenAI-compatible model catalog request failed\n  endpoint: {}\n  auth: {}\n  status: {}\n  response: {}\nHint: verify the base URL includes the API version (usually /v1), the key is valid for this endpoint, and the provider supports GET /models.",
            url,
            auth.label(),
            status,
            body
        );
    }

    let raw_body = response
        .text()
        .await
        .with_context(|| format!("Failed to read model catalog response body from {}", url))?;
    let models = parse_openai_compatible_models_response(&raw_body).with_context(|| {
            format!(
                "Failed to parse OpenAI-compatible model catalog response\n  endpoint: {}\n  auth: {}\n  expected: JSON object with a `data` or `models` array, or a top-level array, with model objects containing at least `id` or `name`\n  response: {}",
                url,
                auth.label(),
                crate::alphacode_base::util::truncate_str(&raw_body.trim().replace('\n', "\\n"), 1200)
            )
        })?;

    if let Some(namespace) = cache_namespace.as_deref() {
        save_disk_cache_with_source_for_namespace(namespace, &models, Some(&api_base));
    } else {
        save_disk_cache_with_source(&models, Some(&api_base));
    }

    if let Some(now) = current_unix_secs() {
        let mut cache = models_cache.write().await;
        cache.models = models.clone();
        cache.fetched = true;
        cache.cached_at = Some(now);
    } else {
        let mut cache = models_cache.write().await;
        cache.models = models.clone();
        cache.fetched = true;
    }

    Ok(models)
}

pub(crate) fn parse_openai_compatible_models_response(raw_body: &str) -> Result<Vec<ModelInfo>> {
    let value: Value = serde_json::from_str(raw_body)?;
    let items = match &value {
        Value::Array(items) => items,
        Value::Object(object) => object
            .get("data")
            .or_else(|| object.get("models"))
            .and_then(Value::as_array)
            .context("missing model array")?,
        _ => anyhow::bail!("model catalog response must be an object or array"),
    };

    let mut models = Vec::new();
    for item in items {
        if let Some(model) = parse_model_info_value(item) {
            models.push(model);
        }
    }

    if models.is_empty() {
        anyhow::bail!("model catalog response did not contain any valid model objects");
    }

    Ok(models)
}

/// Resolve a local server's initial model before constructing the synchronous
/// provider. A fresh LM Studio install has no disk catalog yet, so provider
/// construction cannot choose a model until this first request completes.
pub async fn discover_local_initial_model(
    api_base: &str,
    profile_id: &str,
    api_key: Option<&str>,
) -> Result<String> {
    let url = openai_compat_models_url(api_base).context("invalid local model server URL")?;
    let request = crate::alphacode_provider_core::shared_http_client()
        .get(&url)
        .timeout(std::time::Duration::from_secs(5));
    let auth = if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
        ProviderAuth::AuthorizationBearer {
            token: key.to_string(),
            label: format!("{profile_id} API key"),
        }
    } else {
        ProviderAuth::None {
            label: no_auth_label(api_base),
        }
    };
    let response = send_with_optional_local_auth_fallback(request, &auth, api_base, false)
        .await
        .with_context(|| format!("Could not reach {profile_id} at {url}. Start its local server and load a chat model."))?
        .error_for_status()
        .with_context(|| format!("{profile_id} rejected the model list request at {url}"))?;
    let body = response
        .text()
        .await
        .context("could not read local model list")?;
    let models = parse_openai_compatible_models_response(&body)?;
    let model = select_local_initial_model(&models, profile_id)
        .context("the local server has no chat model loaded")?;
    save_disk_cache_with_source_for_namespace(profile_id, &models, Some(api_base));
    Ok(model.to_string())
}

pub(super) fn select_local_initial_model<'a>(
    models: &'a [ModelInfo],
    profile_id: &str,
) -> Option<&'a str> {
    models.iter().map(|model| model.id.trim()).find(|id| {
        crate::alphacode_base::provider::is_listable_model_name(id)
            && crate::provider_catalog::openai_compatible_profile_model_supports_chat(
                profile_id, id,
            )
    })
}

pub(super) fn parse_model_info_value(value: &Value) -> Option<ModelInfo> {
    let object = value.as_object()?;
    let id = ["id", "name"]
        .iter()
        .filter_map(|key| object.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|id| !id.is_empty())?
        .to_string();
    let name = ["display_name", "displayName", "name"]
        .iter()
        .filter_map(|key| object.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|name| !name.is_empty())
        .unwrap_or(&id)
        .to_string();

    Some(ModelInfo {
        id,
        name,
        context_length: first_u64_field(
            object,
            &[
                "context_length",
                "contextLength",
                "max_context_length",
                "max_context_window",
                "maxModelLength",
                "max_model_len",
                "trainingContextLength",
            ],
        )
        // llama.cpp's /v1/models reports the serving context only inside
        // `meta` (`n_ctx`, with `n_ctx_train` as the trained maximum). Without
        // this, local llama.cpp models fall back to the generic 200K default
        // and the context gauge overstates the real window (issue #447).
        .or_else(|| {
            object
                .get("meta")
                .and_then(Value::as_object)
                .and_then(|meta| first_u64_field(meta, &["n_ctx", "n_ctx_train"]))
        }),
        pricing: parse_model_pricing(object.get("pricing")),
        created: object.get("created").and_then(value_as_u64),
        supported_endpoint_types: string_list_field(object, &["supported_endpoint_types"]),
        endpoint_capabilities: string_list_field(object, &["endpoint_capabilities", "type"]),
        input_modalities: object
            .get("architecture")
            .and_then(Value::as_object)
            .map(|architecture| {
                string_list_field(architecture, &["input_modalities", "modality_input"])
            })
            .unwrap_or_default(),
    })
}

/// Read a list-of-strings field, tolerating the two shapes gateways use:
/// a JSON array, or a comma/space separated string.
pub(super) fn string_list_field(
    object: &serde_json::Map<String, Value>,
    keys: &[&str],
) -> Vec<String> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        match value {
            Value::Array(items) => {
                return items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|item| item.trim().to_ascii_lowercase())
                    .filter(|item| !item.is_empty())
                    .collect();
            }
            Value::String(text) => {
                return text
                    .split([',', ' ', '|'])
                    .map(|item| item.trim().to_ascii_lowercase())
                    .filter(|item| !item.is_empty())
                    .collect();
            }
            _ => {}
        }
    }
    Vec::new()
}

pub(super) fn first_u64_field(
    object: &serde_json::Map<String, Value>,
    keys: &[&str],
) -> Option<u64> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(value_as_u64))
}

pub(super) fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

pub(super) fn value_as_pricing_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

pub(super) fn parse_model_pricing(value: Option<&Value>) -> ModelPricing {
    let Some(Value::Object(object)) = value else {
        return ModelPricing::default();
    };

    ModelPricing {
        prompt: object
            .get("prompt")
            .or_else(|| object.get("input"))
            .and_then(value_as_pricing_string),
        completion: object
            .get("completion")
            .or_else(|| object.get("output"))
            .and_then(value_as_pricing_string),
        input_cache_read: object
            .get("input_cache_read")
            .or_else(|| object.get("cached_input"))
            .and_then(value_as_pricing_string),
        input_cache_write: object
            .get("input_cache_write")
            .and_then(value_as_pricing_string),
    }
}

pub(super) fn models_fingerprint(models: &[ModelInfo]) -> String {
    serde_json::to_string(models).unwrap_or_default()
}

pub(super) fn endpoints_fingerprint(endpoints: &[EndpointInfo]) -> String {
    serde_json::to_string(endpoints).unwrap_or_default()
}

impl OpenRouterProvider {
    /// Check if OPENROUTER_API_KEY is available (env var or config file)
    pub fn has_credentials() -> bool {
        if matches!(
            configured_dynamic_bearer_provider().as_deref(),
            Some("azure")
        ) {
            return crate::alphacode_base::auth::azure::has_configuration();
        }
        if configured_allow_no_auth() {
            return true;
        }
        Self::get_api_key().is_some()
    }
}

impl OpenRouterProvider {
    pub(super) fn resolve_auth() -> Result<ProviderAuth> {
        if let Some(provider) = configured_dynamic_bearer_provider() {
            return match provider.as_str() {
                "azure" => {
                    if crate::alphacode_base::auth::azure::has_configuration() {
                        Ok(ProviderAuth::AzureEntra {
                            label: "Azure OpenAI Entra ID".to_string(),
                        })
                    } else {
                        anyhow::bail!(
                            "Azure OpenAI is configured for Entra ID, but Azure settings are incomplete. Run `alphacode login --provider azure`."
                        )
                    }
                }
                other => anyhow::bail!(
                    "Unsupported ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER '{}'.",
                    other
                ),
            };
        }

        if configured_allow_no_auth() {
            if let Some(api_key) = Self::get_api_key() {
                let key_name = configured_api_key_name();
                return Ok(match configured_auth_header_mode() {
                    AuthHeaderMode::AuthorizationBearer => ProviderAuth::AuthorizationBearer {
                        token: api_key,
                        label: key_name,
                    },
                    AuthHeaderMode::ApiKey => ProviderAuth::HeaderValue {
                        header_name: configured_auth_header_name(),
                        value: api_key,
                        label: key_name,
                    },
                });
            }
            return Ok(ProviderAuth::None {
                label: no_auth_label(&configured_api_base()),
            });
        }

        let key_name = configured_api_key_name();
        let api_key = Self::get_api_key().ok_or_else(|| {
            let env_file = configured_env_file_name();
            let path = crate::alphacode_base::storage::app_config_dir()
                .map(|dir| dir.join(&env_file).display().to_string())
                .unwrap_or_else(|_| env_file.clone());
            anyhow::anyhow!("{} not found in environment or {}", key_name, path)
        })?;

        Ok(match configured_auth_header_mode() {
            AuthHeaderMode::AuthorizationBearer => ProviderAuth::AuthorizationBearer {
                token: api_key,
                label: key_name,
            },
            AuthHeaderMode::ApiKey => ProviderAuth::HeaderValue {
                header_name: configured_auth_header_name(),
                value: api_key,
                label: key_name,
            },
        })
    }
}

impl OpenRouterProvider {
    /// Get API key from environment or config file
    pub(super) fn get_api_key() -> Option<String> {
        let key_name = configured_api_key_name();
        let env_file = configured_env_file_name();
        // R-11: resolve through the multi-key rotation, so a provider
        // constructed after a quota error starts on the next configured
        // key. With a single configured key this is exactly the plain
        // single-key lookup.
        crate::alphacode_provider_env::current_api_key_from_rotation(&key_name, &env_file)
    }
}

impl OpenRouterProvider {
    /// Fetch available models from OpenRouter API (with disk caching)
    pub async fn fetch_models(&self) -> Result<Vec<ModelInfo>> {
        let _fetch_guard = self.model_fetch_lock.lock().await;
        if !self.supports_model_catalog {
            return Ok(Vec::new());
        }

        // Check in-memory cache first
        {
            let cache = self.models_cache.read().await;
            if cache.fetched {
                if let Some(cached_at) = cache
                    .cached_at
                    .and_then(|t| current_unix_secs().map(|now| now.saturating_sub(t)))
                {
                    self.maybe_schedule_model_catalog_refresh(cached_at, "memory cache");
                }
                return Ok(cache.models.clone());
            }
        }

        // Check disk cache
        if let Some(cache_entry) = self.load_usable_model_disk_cache_entry() {
            let cache_age = current_unix_secs()
                .map(|now| now.saturating_sub(cache_entry.cached_at))
                .unwrap_or(0);
            let mut cache = self.models_cache.write().await;
            cache.models = cache_entry.models.clone();
            cache.fetched = true;
            cache.cached_at = Some(cache_entry.cached_at);
            drop(cache);
            self.maybe_schedule_model_catalog_refresh(cache_age, "disk cache");
            return Ok(cache_entry.models);
        }

        if self
            .models_cache
            .read()
            .await
            .last_failure_at
            .is_some_and(|failed| {
                failed.elapsed().as_secs() < self.model_catalog_refresh_intervals().1
            })
        {
            anyhow::bail!(
                "Model catalog refresh cooling down after a failed request; use /refresh-model-list to retry now"
            );
        }

        fetch_models_from_api(
            self.client.clone(),
            self.api_base.clone(),
            self.auth.clone(),
            Arc::clone(&self.models_cache),
            self.foreground_cache_namespace(),
        )
        .await
    }
}

impl OpenRouterProvider {
    /// Force refresh the models cache from API
    pub async fn refresh_models(&self) -> Result<Vec<ModelInfo>> {
        let _fetch_guard = self.model_fetch_lock.lock().await;
        // Some compatible gateways expose an automatic model router instead
        // of a useful /models catalog. These profiles intentionally rely on
        // their static route alias; probing /models can fail or return models
        // that are unrelated to the route the user selected.
        if !self.supports_model_catalog {
            return Ok(Vec::new());
        }

        fetch_models_from_api(
            self.client.clone(),
            self.api_base.clone(),
            self.auth.clone(),
            Arc::clone(&self.models_cache),
            self.foreground_cache_namespace(),
        )
        .await
    }
}

impl OpenRouterProvider {
    /// Fetch per-provider endpoint data for a model from OpenRouter API.
    /// Returns cached data if available and fresh (1-hour TTL).
    pub async fn fetch_endpoints(&self, model: &str) -> Result<Vec<EndpointInfo>> {
        if !self.supports_provider_features || !self.supports_model_catalog {
            return Ok(Vec::new());
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        // Check in-memory cache
        {
            let cache = self.endpoints_cache.read().await;
            if let Some((cached_at, endpoints)) = cache.get(model)
                && now - cached_at < ENDPOINTS_CACHE_TTL_SECS
            {
                return Ok(endpoints.clone());
            }
        }

        // Check disk cache
        if let Some(endpoints) = load_endpoints_disk_cache(model) {
            let mut cache = self.endpoints_cache.write().await;
            cache.insert(model.to_string(), (now, endpoints.clone()));
            return Ok(endpoints);
        }

        // Fetch from API
        let url = format!("{}/models/{}/endpoints", self.api_base, model);
        let response = apply_opencode_provider_headers(
            apply_agentrouter_client_headers(
                self.auth.apply(self.client.get(&url)).await?,
                &self.api_base,
            ),
            &self.api_base,
        )
        .audited_send()
        .await
        .context("Failed to fetch endpoint data")?;

        if !response.status().is_success() {
            let status = response.status();
            let body = crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
            anyhow::bail!("Endpoints API error ({}): {}", status, body);
        }

        #[derive(Deserialize)]
        struct EndpointsWrapper {
            endpoints: Vec<EndpointInfo>,
        }

        #[derive(Deserialize)]
        struct EndpointsResponse {
            data: EndpointsWrapper,
        }

        let resp: EndpointsResponse = response
            .json()
            .await
            .context("Failed to parse endpoints response")?;

        let endpoints = resp.data.endpoints;

        // Save to disk cache
        save_endpoints_disk_cache(model, &endpoints);

        // Update in-memory cache
        {
            let mut cache = self.endpoints_cache.write().await;
            cache.insert(model.to_string(), (now, endpoints.clone()));
        }

        Ok(endpoints)
    }
}

impl OpenRouterProvider {
    /// Force refresh per-provider endpoint data for a model from the API.
    pub async fn refresh_endpoints(&self, model: &str) -> Result<Vec<EndpointInfo>> {
        if !self.supports_provider_features || !self.supports_model_catalog {
            return Ok(Vec::new());
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let url = format!("{}/models/{}/endpoints", self.api_base, model);
        let response = apply_opencode_provider_headers(
            apply_agentrouter_client_headers(
                self.auth.apply(self.client.get(&url)).await?,
                &self.api_base,
            ),
            &self.api_base,
        )
        .audited_send()
        .await
        .context("Failed to refresh endpoint data")?;

        if !response.status().is_success() {
            let status = response.status();
            let body = crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
            anyhow::bail!("Endpoints API error ({}): {}", status, body);
        }

        #[derive(Deserialize)]
        struct EndpointsWrapper {
            endpoints: Vec<EndpointInfo>,
        }

        #[derive(Deserialize)]
        struct EndpointsResponse {
            data: EndpointsWrapper,
        }

        let resp: EndpointsResponse = response
            .json()
            .await
            .context("Failed to parse endpoints response")?;

        let endpoints = resp.data.endpoints;
        save_endpoints_disk_cache(model, &endpoints);

        let mut cache = self.endpoints_cache.write().await;
        cache.insert(model.to_string(), (now, endpoints.clone()));

        Ok(endpoints)
    }
}

impl OpenRouterProvider {
    /// Get context length for a model
    pub async fn context_length_for_model(&self, model_id: &str) -> Option<u64> {
        if let Ok(models) = self.fetch_models().await {
            models
                .iter()
                .find(|m| m.id == model_id)
                .and_then(|m| m.context_length)
        } else {
            None
        }
    }
}

impl OpenRouterProvider {
    pub(super) async fn model_pricing(&self, model_id: &str) -> Option<ModelPricing> {
        // Scope the read guard: `fetch_models()` below takes a write guard on the
        // same `RwLock`, and tokio's writers block new/holding readers, so holding
        // this guard across the fetch deadlocks on a cold catalog (issue #649).
        {
            let cache = self.models_cache.read().await;
            if cache.fetched
                && let Some(model) = cache.models.iter().find(|m| m.id == model_id)
            {
                return Some(model.pricing.clone());
            }
        }

        if let Some(cache_entry) = self.load_usable_model_disk_cache_entry() {
            let models = cache_entry.models;
            let pricing = models
                .iter()
                .find(|m| m.id == model_id)
                .map(|m| m.pricing.clone());
            if pricing.is_some() {
                if let Ok(mut cache) = self.models_cache.try_write() {
                    cache.models = models;
                    cache.fetched = true;
                }
                return pricing;
            }
        }

        if let Ok(models) = self.fetch_models().await
            && let Some(model) = models.iter().find(|m| m.id == model_id)
        {
            return Some(model.pricing.clone());
        }

        None
    }
}

impl OpenRouterProvider {
    pub(super) async fn model_supports_cache(&self, model_id: &str) -> bool {
        // Check model-level pricing first
        if let Some(pricing) = self.model_pricing(model_id).await {
            let has_cache_read = pricing
                .input_cache_read
                .as_deref()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
                > 0.0;
            let has_cache_write = pricing
                .input_cache_write
                .as_deref()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
                > 0.0;
            if has_cache_read || has_cache_write {
                return true;
            }
        }

        // Check per-provider endpoint data (any provider supporting cache is enough)
        let endpoints = load_endpoints_disk_cache(model_id).or_else(|| {
            self.endpoints_cache
                .try_read()
                .ok()?
                .get(model_id)
                .map(|(_, eps)| eps.clone())
        });
        if let Some(endpoints) = endpoints {
            return endpoints.iter().any(|e| {
                e.supports_implicit_caching == Some(true)
                    || e.pricing
                        .input_cache_read
                        .as_deref()
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(0.0)
                        > 0.0
            });
        }

        false
    }
}
