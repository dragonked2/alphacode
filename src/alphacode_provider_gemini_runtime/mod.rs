//! Gemini provider runtime (Google Code Assist OAuth + official Developer API
//! key), moved out of `alphacode-base` so provider edits compile only this crate
//! plus a binary relink instead of rebuilding the base -> app-core -> tui
//! spine. The binary's composition root registers [`GeminiProvider`] with
//! `crate::alphacode_base::provider::external` at startup.

use crate::alphacode_base::auth::{antigravity as antigravity_auth, gemini as gemini_auth};
use crate::alphacode_base::provider::{antigravity as antigravity_provider_meta, external};
use crate::alphacode_message_types::{ConnectionPhase, Message, StreamEvent, ToolDefinition};
use crate::alphacode_provider_core::{EventStream, Provider};
pub use crate::alphacode_provider_gemini::{
    AVAILABLE_MODELS, CODE_ASSIST_API_VERSION, CODE_ASSIST_ENDPOINT, ClientMetadata,
    CodeAssistGenerateRequest, CodeAssistGenerateResponse, DEFAULT_MODEL, GEMINI_API_ENDPOINT,
    GEMINI_API_VERSION, GeminiCandidate, GeminiContent, GeminiFunctionCall,
    GeminiFunctionCallingConfig, GeminiFunctionDeclaration, GeminiFunctionResponse, GeminiPart,
    GeminiPromptFeedback, GeminiRuntimeState, GeminiTool, GeminiToolConfig, GeminiUsageMetadata,
    GeminiUserTier, IneligibleTier, InlineData, LoadCodeAssistRequest, LoadCodeAssistResponse,
    LongRunningOperationResponse, OnboardUserRequest, OnboardUserResponse, ProjectRef,
    USER_TIER_FREE, VertexGenerateContentRequest, VertexGenerateContentResponse, build_contents,
    build_system_instruction_with_tool_guard, build_tools, choose_onboard_tier, client_metadata,
    extract_gemini_model_ids, gemini_fallback_models, google_cloud_project_from_env,
    ineligible_or_project_error, is_gemini_model_id, load_code_assist_request,
    merge_gemini_model_lists, validate_load_code_assist_response,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use futures::StreamExt as _;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
struct PersistedCatalog {
    models: Vec<String>,
    fetched_at_rfc3339: String,
}

pub struct GeminiProvider {
    client: reqwest::Client,
    model: Arc<RwLock<String>>,
    state: Arc<Mutex<Option<GeminiRuntimeState>>>,
    fetched_models: Arc<RwLock<Vec<String>>>,
    code_assist_unsupported: Arc<AtomicBool>,
    antigravity_fallback: Arc<Mutex<Option<Arc<dyn Provider>>>>,
    antigravity_gemini_models: Arc<RwLock<Vec<String>>>,
}

/// How the Gemini provider authenticates to Google.
#[derive(Clone)]
enum GeminiAuthMode {
    /// OAuth Code Assist (cloudcode-pa, free tier). The default when no API key
    /// is configured.
    Oauth,
    /// Official Gemini Developer API key (Google AI Studio), sent as
    /// `x-goog-api-key` to `generativelanguage.googleapis.com`.
    ApiKey(String),
}

impl GeminiProvider {
    fn persisted_catalog_path() -> Result<std::path::PathBuf> {
        Ok(crate::alphacode_base::storage::app_config_dir()?.join("gemini_models_cache.json"))
    }

    fn load_persisted_catalog() -> Option<PersistedCatalog> {
        let path = Self::persisted_catalog_path().ok()?;
        crate::alphacode_base::storage::read_json(&path)
            .ok()
            .filter(|catalog: &PersistedCatalog| !catalog.models.is_empty())
    }

    fn persist_catalog(models: &[String]) {
        if models.is_empty() {
            return;
        }
        let Ok(path) = Self::persisted_catalog_path() else {
            return;
        };
        let payload = PersistedCatalog {
            models: models.to_vec(),
            fetched_at_rfc3339: Utc::now().to_rfc3339(),
        };
        if let Err(error) = crate::alphacode_base::storage::write_json(&path, &payload) {
            crate::alphacode_base::logging::warn(&format!(
                "Failed to persist Gemini model catalog {}: {}",
                path.display(),
                error
            ));
        }
    }

    fn seed_cached_catalog(&self) {
        if let Some(catalog) = Self::load_persisted_catalog()
            && let Ok(mut models) = self.fetched_models.write()
        {
            *models = catalog.models;
        }
    }

    pub fn new() -> Self {
        let model =
            std::env::var("ALPHACODE_GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        let provider = Self {
            client: gemini_http_client(),
            model: Arc::new(RwLock::new(model)),
            state: Arc::new(Mutex::new(None)),
            fetched_models: Arc::new(RwLock::new(Vec::new())),
            code_assist_unsupported: Arc::new(AtomicBool::new(false)),
            antigravity_fallback: Arc::new(Mutex::new(None)),
            antigravity_gemini_models: Arc::new(RwLock::new(Vec::new())),
        };
        provider.seed_cached_catalog();
        provider
    }

    fn base_url() -> String {
        let endpoint = std::env::var("CODE_ASSIST_ENDPOINT")
            .unwrap_or_else(|_| CODE_ASSIST_ENDPOINT.to_string());
        let version = std::env::var("CODE_ASSIST_API_VERSION")
            .unwrap_or_else(|_| CODE_ASSIST_API_VERSION.to_string());
        format!("{endpoint}/{version}")
    }

    /// Base URL for the official Gemini Developer API (Google AI Studio).
    fn developer_api_base_url() -> String {
        let endpoint = std::env::var("GEMINI_API_ENDPOINT")
            .unwrap_or_else(|_| GEMINI_API_ENDPOINT.to_string());
        let version =
            std::env::var("GEMINI_API_VERSION").unwrap_or_else(|_| GEMINI_API_VERSION.to_string());
        format!(
            "{}/{}",
            endpoint.trim_end_matches('/'),
            version.trim_matches('/')
        )
    }

    /// Resolve the active authentication mode.
    ///
    /// An official Gemini Developer API key takes precedence over OAuth Code
    /// Assist credentials: it points at `generativelanguage.googleapis.com` with
    /// the key's own (often higher) quota, while OAuth uses the free
    /// cloudcode-pa tier. Set `ALPHACODE_GEMINI_FORCE_OAUTH=1` to pin OAuth even when
    /// a key is present.
    fn auth_mode() -> GeminiAuthMode {
        let force_oauth = std::env::var("ALPHACODE_GEMINI_FORCE_OAUTH")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
            })
            .unwrap_or(false);
        if !force_oauth && let Some(api_key) = gemini_auth::api_key() {
            return GeminiAuthMode::ApiKey(api_key);
        }
        GeminiAuthMode::Oauth
    }

    async fn ensure_state(&self) -> Result<GeminiRuntimeState> {
        // The Developer API key path is stateless: there is no Code Assist
        // project/onboarding handshake, so synthesize a lightweight session.
        if let GeminiAuthMode::ApiKey(_) = Self::auth_mode() {
            let mut guard = self.state.lock().await;
            if let Some(state) = guard.clone() {
                return Ok(state);
            }
            let state = GeminiRuntimeState {
                project_id: String::new(),
                session_id: Uuid::new_v4().to_string(),
            };
            *guard = Some(state.clone());
            return Ok(state);
        }

        let mut guard = self.state.lock().await;
        if let Some(state) = guard.clone() {
            return Ok(state);
        }

        let state = self.setup_runtime_state().await?;
        *guard = Some(state.clone());
        Ok(state)
    }

    async fn setup_runtime_state(&self) -> Result<GeminiRuntimeState> {
        let project_id_env = google_cloud_project_from_env();
        let metadata = client_metadata(project_id_env.clone());
        let load_req = load_code_assist_request(project_id_env.clone(), metadata.clone());
        let load_res: LoadCodeAssistResponse =
            match self.post_json("loadCodeAssist", &load_req).await {
                Ok(response) => response,
                Err(err) if is_vpc_sc_error(&err) => LoadCodeAssistResponse {
                    current_tier: Some(GeminiUserTier {
                        id: Some("standard-tier".to_string()),
                        name: None,
                        is_default: None,
                    }),
                    allowed_tiers: None,
                    ineligible_tiers: None,
                    cloudaicompanion_project: None,
                    paid_tier: None,
                },
                Err(err) if is_gemini_code_assist_unsupported_error(&err) => {
                    self.code_assist_unsupported.store(true, Ordering::Relaxed);
                    return Err(code_assist_retired_error(err));
                }
                Err(err) => {
                    return Err(err)
                        .context("Gemini Code Assist setup failed during loadCodeAssist");
                }
            };

        validate_load_code_assist_response(&load_res)?;

        let project_id = if load_res.current_tier.is_some() {
            if let Some(project_id) = load_res.cloudaicompanion_project.clone() {
                project_id
            } else if let Some(project_id) = project_id_env.clone() {
                project_id
            } else {
                return Err(ineligible_or_project_error(&load_res));
            }
        } else {
            let tier = choose_onboard_tier(&load_res);
            let onboard_req = if tier.id.as_deref() == Some(USER_TIER_FREE) {
                OnboardUserRequest {
                    tier_id: tier.id.clone(),
                    cloudaicompanion_project: None,
                    metadata: Some(ClientMetadata {
                        ide_type: "IDE_UNSPECIFIED",
                        platform: "PLATFORM_UNSPECIFIED",
                        plugin_type: "GEMINI",
                        duet_project: None,
                    }),
                }
            } else {
                OnboardUserRequest {
                    tier_id: tier.id.clone(),
                    cloudaicompanion_project: project_id_env.clone(),
                    metadata: Some(metadata.clone()),
                }
            };
            let mut lro: LongRunningOperationResponse = self
                .post_json("onboardUser", &onboard_req)
                .await
                .context("Gemini Code Assist onboarding failed")?;
            while !lro.done.unwrap_or(false) {
                let op_name = lro.name.clone().ok_or_else(|| {
                    anyhow::anyhow!("Gemini onboarding returned no operation name")
                })?;
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                lro = self
                    .get_operation(&op_name)
                    .await
                    .context("Gemini onboarding polling failed")?;
            }

            if let Some(project_id) = lro
                .response
                .and_then(|response| response.cloudaicompanion_project)
                .and_then(|project| project.id)
            {
                project_id
            } else if let Some(project_id) = project_id_env.clone() {
                project_id
            } else {
                return Err(ineligible_or_project_error(&load_res));
            }
        };

        Ok(GeminiRuntimeState {
            project_id,
            session_id: Uuid::new_v4().to_string(),
        })
    }

    async fn refresh_available_models(&self) -> Result<Vec<String>> {
        if let GeminiAuthMode::ApiKey(api_key) = Self::auth_mode() {
            return self.refresh_available_models_api_key(&api_key).await;
        }
        if self.code_assist_unsupported.load(Ordering::Relaxed)
            && antigravity_auth::has_cached_auth()
        {
            return Ok(self.refresh_antigravity_gemini_models().await);
        }
        let project_id_env = google_cloud_project_from_env();
        let load_req = load_code_assist_request(
            project_id_env.clone(),
            client_metadata(project_id_env.clone()),
        );
        let response: Value = match self.post_json("loadCodeAssist", &load_req).await {
            Ok(response) => response,
            Err(err) if is_vpc_sc_error(&err) => Value::Null,
            Err(err) if is_gemini_code_assist_unsupported_error(&err) => {
                self.code_assist_unsupported.store(true, Ordering::Relaxed);
                if let Some(api_key) = gemini_auth::api_key() {
                    return self.refresh_available_models_api_key(&api_key).await;
                }
                if antigravity_auth::has_cached_auth() {
                    let models = self.refresh_antigravity_gemini_models().await;
                    crate::alphacode_base::logging::info(&format!(
                        "Gemini Code Assist OAuth is retired for individual accounts; surfacing Antigravity Gemini models: {}",
                        models.join(", ")
                    ));
                    crate::alphacode_base::bus::Bus::global().publish_models_updated();
                    return Ok(models);
                }
                return Err(code_assist_retired_error(err));
            }
            Err(err) => {
                return Err(err).context("Gemini model discovery failed during loadCodeAssist");
            }
        };

        let mut models = extract_gemini_model_ids(&response);
        if models.is_empty() {
            // loadCodeAssist does not expose a model catalog; fall back to the
            // public Gemini models endpoint using the OAuth bearer token.
            models = self.refresh_available_models_oauth_bearer().await;
        }
        if !models.is_empty() {
            crate::alphacode_base::logging::info(&format!(
                "Discovered Gemini Code Assist models: {}",
                models.join(", ")
            ));
            if let Ok(mut guard) = self.fetched_models.write() {
                *guard = models.clone();
            }
            Self::persist_catalog(&models);
        }
        Ok(models)
    }

    /// Discover models via the official Developer API `ListModels` endpoint.
    /// Returned names look like `models/gemini-2.5-pro`, so strip the prefix
    /// before normalizing through the shared catalog merge.
    async fn refresh_available_models_api_key(&self, api_key: &str) -> Result<Vec<String>> {
        let url = format!("{}/models", Self::developer_api_base_url());
        let response: Value = match self.get_json_api_key(&url, api_key, "ListModels").await {
            Ok(response) => response,
            Err(err) => {
                crate::alphacode_base::logging::info(&format!(
                    "Gemini Developer API model discovery failed: {err:#}"
                ));
                return Ok(Vec::new());
            }
        };

        let raw: Vec<String> = response
            .get("models")
            .and_then(|models| models.as_array())
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| model.get("name").and_then(|name| name.as_str()))
                    .map(|name| name.trim_start_matches("models/").to_string())
                    .collect()
            })
            .unwrap_or_default();

        let models = merge_gemini_model_lists(raw);
        if !models.is_empty() {
            crate::alphacode_base::logging::info(&format!(
                "Discovered Gemini Developer API models: {}",
                models.join(", ")
            ));
            if let Ok(mut guard) = self.fetched_models.write() {
                *guard = models.clone();
            }
            Self::persist_catalog(&models);
        }
        Ok(models)
    }

    /// Discover models via the public Gemini models endpoint using an OAuth
    /// bearer token. This is the OAuth fallback when loadCodeAssist does not
    /// expose a model catalog.
    async fn refresh_available_models_oauth_bearer(&self) -> Vec<String> {
        let tokens = match gemini_auth::load_or_refresh_tokens().await {
            Ok(tokens) => tokens,
            Err(err) => {
                crate::alphacode_base::logging::info(&format!(
                    "Gemini OAuth model discovery skipped (no OAuth token): {err:#}"
                ));
                return Vec::new();
            }
        };
        let url = format!("{}/models?pageSize=1000", Self::developer_api_base_url());
        let response: Value = match self
            .send_with_retry(
                |client| {
                    client
                        .get(&url)
                        .bearer_auth(&tokens.access_token)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                },
                &url,
            )
            .await
        {
            Ok(resp) => {
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body =
                        crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
                    crate::alphacode_base::logging::info(&format!(
                        "Gemini OAuth model discovery failed (HTTP {}): {}",
                        status,
                        body.trim()
                    ));
                    return Vec::new();
                }
                match resp.json().await {
                    Ok(v) => v,
                    Err(err) => {
                        crate::alphacode_base::logging::info(&format!(
                            "Gemini OAuth model discovery parse failed: {err:#}"
                        ));
                        return Vec::new();
                    }
                }
            }
            Err(err) => {
                crate::alphacode_base::logging::info(&format!(
                    "Gemini OAuth model discovery failed: {err:#}"
                ));
                return Vec::new();
            }
        };

        let raw: Vec<String> = response
            .get("models")
            .and_then(|models| models.as_array())
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| model.get("name").and_then(|name| name.as_str()))
                    .map(|name| name.trim_start_matches("models/").to_string())
                    .collect()
            })
            .unwrap_or_default();

        merge_gemini_model_lists(raw)
    }

    /// Send a request with up to [`crate::alphacode_provider_core::retry::MAX_ATTEMPTS`]
    /// attempts. The `make` closure produces a fully-configured (auth + body)
    /// request builder for each try. Backoff honors the server's `Retry-After`
    /// header when present, otherwise uses the unified policy.
    ///
    /// The client is **reused across attempts**: `reqwest::Client` is an
    /// `Arc` handle, so cloning it is a refcount bump. The previous code
    /// built a brand-new client per retry, which meant a fresh TCP handshake,
    /// TLS handshake, HTTP/1.1 negotiation, connection-pool allocation and
    /// certificate-store load on every attempt — 50-150ms of setup against a
    /// 30-100ms RTT to Google, before the request was even sent.
    async fn send_with_retry<F>(&self, make: F, url: &str) -> Result<reqwest::Response>
    where
        F: Fn(reqwest::Client) -> reqwest::RequestBuilder,
    {
        use crate::alphacode_provider_core::retry::{
            MAX_ATTEMPTS, RetryReason, backoff_for, stream_retry_limit_reached,
        };
        use crate::alphacode_provider_core::retry_after::{
            error_with_retry_after, requires_manual_retry, retry_after, retry_after_from_error,
        };
        let mut last_error: Option<anyhow::Error> = None;
        for attempt in 0..MAX_ATTEMPTS {
            let client = self.client.clone();
            let response_result =
                crate::alphacode_provider_core::transport::send_with_initial_response_timeout(
                    make(client),
                    Duration::from_secs(30),
                )
                .await;
            match response_result {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        return Ok(response);
                    }
                    // Non-2xx: drain the body, decide retry, possibly sleep.
                    let parsed_hint = retry_after(response.headers());
                    let body = response
                        .text()
                        .await
                        .unwrap_or_else(|_| String::from("<unreadable body>"));
                    let error = error_with_retry_after(
                        format!("Gemini request to {url} failed: HTTP {status}: {body}"),
                        parsed_hint,
                    );
                    // The agent owns the bounded account-level rate-limit
                    // retry budget; nesting five retries here multiplies it.
                    if status.as_u16() == 429 || requires_manual_retry(&error) {
                        return Err(error);
                    }

                    if !status.is_server_error() && !matches!(status.as_u16(), 408 | 409) {
                        return Err(error);
                    }
                    if attempt + 1 >= MAX_ATTEMPTS {
                        return Err(stream_retry_limit_reached(error, MAX_ATTEMPTS));
                    }
                    let delay = backoff_for(
                        RetryReason::ServerError,
                        attempt,
                        retry_after_from_error(&error),
                    );
                    crate::alphacode_base::logging::warn(&format!(
                        "[retry] Gemini {url}: attempt {} after {delay:?} (server error)",
                        attempt + 1
                    ));
                    tokio::time::sleep(delay).await;
                }
                Err(err) if requires_manual_retry(&err) => {
                    return Err(err);
                }
                Err(err)
                    if err
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(is_transient_gemini_transport_error)
                        || crate::alphacode_provider_core::is_transient_transport_error(
                            &format!("{err:#}"),
                        ) =>
                {
                    last_error = Some(err);
                    if attempt + 1 >= MAX_ATTEMPTS {
                        break;
                    }
                    let delay = backoff_for(RetryReason::TransportFault, attempt, None);
                    crate::alphacode_base::logging::warn(&format!(
                        "[retry] Gemini {url}: attempt {} after {delay:?} (transport fault)",
                        attempt + 1
                    ));
                    tokio::time::sleep(delay).await;
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("Gemini request to {url} failed"));
                }
            }
        }
        let err = last_error.unwrap_or_else(|| anyhow::anyhow!("Gemini request failed"));
        Err(stream_retry_limit_reached(
            err.context(format!("Gemini request to {url} failed")),
            MAX_ATTEMPTS,
        ))
    }
    async fn post_json<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &impl Serialize,
    ) -> Result<T> {
        let tokens = gemini_auth::load_or_refresh_tokens().await?;
        let url = format!("{}:{method}", Self::base_url());
        // `reqwest` accepts any `Serialize`, so the body is encoded once
        // straight to bytes. The previous code built an intermediate
        // `serde_json::Value` DOM first, which meant serializing the request
        // body twice and materializing every field as a heap-allocated
        // `Value` node in between.
        let resp = self
            .send_with_retry(
                |client| {
                    client
                        .post(&url)
                        .bearer_auth(&tokens.access_token)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .json(body)
                },
                &url,
            )
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
            anyhow::bail!(
                "Gemini request {} failed (HTTP {}): {}",
                method,
                status,
                body.trim()
            );
        }

        resp.json()
            .await
            .with_context(|| format!("Failed to parse Gemini {} response", method))
    }

    /// POST a JSON body to the official Gemini Developer API, authenticating
    /// with an `x-goog-api-key` header instead of an OAuth bearer token.
    async fn post_json_api_key<T: DeserializeOwned>(
        &self,
        url: &str,
        api_key: &str,
        body: &impl Serialize,
        label: &str,
    ) -> Result<T> {
        // See `post_json`: `reqwest` encodes the body once, directly from the
        // `Serialize`, so no intermediate `Value` DOM is needed.
        let resp = self
            .send_with_retry(
                |client| {
                    client
                        .post(url)
                        .header("x-goog-api-key", api_key)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .json(body)
                },
                url,
            )
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
            anyhow::bail!(
                "Gemini request {} failed (HTTP {}): {}",
                label,
                status,
                body.trim()
            );
        }

        resp.json()
            .await
            .with_context(|| format!("Failed to parse Gemini {} response", label))
    }

    /// GET a JSON resource from the official Gemini Developer API using an
    /// `x-goog-api-key` header.
    async fn get_json_api_key<T: DeserializeOwned>(
        &self,
        url: &str,
        api_key: &str,
        label: &str,
    ) -> Result<T> {
        let resp = self
            .send_with_retry(
                |client| {
                    client
                        .get(url)
                        .header("x-goog-api-key", api_key)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                },
                url,
            )
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
            anyhow::bail!("Gemini {} failed (HTTP {}): {}", label, status, body.trim());
        }

        resp.json()
            .await
            .with_context(|| format!("Failed to parse Gemini {} response", label))
    }

    async fn get_operation<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        let tokens = gemini_auth::load_or_refresh_tokens().await?;
        let url = format!("{}/{}", Self::base_url(), name.trim_start_matches('/'));
        let resp = self
            .send_with_retry(
                |client| {
                    client
                        .get(&url)
                        .bearer_auth(&tokens.access_token)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                },
                &url,
            )
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
            anyhow::bail!(
                "Gemini operation lookup failed (HTTP {}): {}",
                status,
                body.trim()
            );
        }

        resp.json()
            .await
            .context("Failed to parse Gemini operation response")
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_content(
        &self,
        auth_mode: &GeminiAuthMode,
        state: &GeminiRuntimeState,
        model: &str,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<CodeAssistGenerateResponse> {
        let request = CodeAssistGenerateRequest {
            model: model.to_string(),
            project: state.project_id.clone(),
            user_prompt_id: Uuid::new_v4().to_string(),
            request: VertexGenerateContentRequest {
                contents: build_contents(messages),
                system_instruction: build_system_instruction_with_tool_guard(
                    system,
                    !tools.is_empty(),
                ),
                tools: build_tools(tools),
                tool_config: if tools.is_empty() {
                    None
                } else {
                    Some(GeminiToolConfig {
                        function_calling_config: GeminiFunctionCallingConfig { mode: "AUTO" },
                    })
                },
                session_id: Some(
                    resume_session_id
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or(&state.session_id)
                        .to_string(),
                ),
            },
        };

        if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
            let contents_value =
                serde_json::to_value(&request.request.contents).unwrap_or(Value::Null);
            let content_items = contents_value.as_array().cloned().unwrap_or_default();
            let system_value = request
                .request
                .system_instruction
                .as_ref()
                .and_then(|system| serde_json::to_value(system).ok());
            let tools_value = request
                .request
                .tools
                .as_ref()
                .and_then(|tools| serde_json::to_value(tools).ok());
            let payload = json!({
                "model": &request.model,
                "contents": contents_value,
                "system_instruction": system_value.as_ref(),
                "tools": tools_value.as_ref(),
                "tool_config": &request.request.tool_config,
            });
            crate::alphacode_provider_core::fingerprint::log_provider_canonical_input(
                "gemini",
                model,
                "gemini_generate_content",
                &payload,
                &content_items,
                system_value.as_ref(),
                tools_value.as_ref(),
                request.request.tools.as_ref().map(|tools| tools.len()),
                &[
                    (
                        "session_id_present",
                        request.request.session_id.is_some().to_string(),
                    ),
                    ("project_present", (!request.project.is_empty()).to_string()),
                ],
            );
        }

        match auth_mode {
            GeminiAuthMode::ApiKey(api_key) => {
                // The Developer API consumes the inner generateContent body
                // directly (no Code Assist envelope) and returns the response
                // without the `{ response: ... }` wrapper, so adapt both sides.
                let mut inner = request.request;
                inner.session_id = None;
                let url = format!(
                    "{}/models/{}:generateContent",
                    Self::developer_api_base_url(),
                    model
                );
                let response: VertexGenerateContentResponse = self
                    .post_json_api_key(&url, api_key, &inner, "generateContent")
                    .await
                    .context("Gemini generateContent failed")?;
                Ok(CodeAssistGenerateResponse {
                    trace_id: None,
                    response: Some(response),
                })
            }
            GeminiAuthMode::Oauth => match self.post_json("generateContent", &request).await {
                Ok(response) => Ok(response),
                Err(err) if is_gemini_code_assist_unsupported_error(&err) => {
                    self.code_assist_unsupported.store(true, Ordering::Relaxed);
                    if let Some(api_key) = gemini_auth::api_key() {
                        crate::alphacode_base::logging::warn(
                            "Gemini Code Assist is no longer supported for this account; \
                                 falling back to the Gemini Developer API key path",
                        );
                        let mut inner = request.request;
                        inner.session_id = None;
                        let url = format!(
                            "{}/models/{}:generateContent",
                            Self::developer_api_base_url(),
                            model
                        );
                        let response: VertexGenerateContentResponse = self
                            .post_json_api_key(&url, &api_key, &inner, "generateContent")
                            .await
                            .context("Gemini generateContent (API key fallback) failed")?;
                        Ok(CodeAssistGenerateResponse {
                            trace_id: None,
                            response: Some(response),
                        })
                    } else {
                        Err(code_assist_retired_error(err))
                    }
                }
                Err(err) => Err(err).context("Gemini generateContent failed"),
            },
        }
    }

    /// Generate a complete Gemini response, rotating API-key credentials on
    /// quota, rate-limit, or transient failures before the response is exposed.
    async fn generate_content_with_key_failover(
        &self,
        state: &GeminiRuntimeState,
        model: &str,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<CodeAssistGenerateResponse> {
        let key_count = gemini_auth::api_key_source()
            .map(|(env_key, env_file)| {
                crate::alphacode_provider_env::load_api_keys_from_env_or_config(env_key, env_file)
                    .len()
            })
            .unwrap_or(0);
        let max_attempts =
            crate::alphacode_provider_core::retry::stream_max_attempts().max(key_count as u32);
        let mut last_error = None;
        for attempt in 0..max_attempts {
            let auth_mode = Self::auth_mode();
            match self
                .generate_content(
                    &auth_mode,
                    state,
                    model,
                    messages,
                    tools,
                    system,
                    resume_session_id,
                )
                .await
            {
                Ok(response) => return Ok(response),
                Err(error) => {
                    let detail = format!("{error:#}").to_ascii_lowercase();
                    let hard_quota =
                        crate::alphacode_provider_core::retry::is_hard_quota_error(&detail);
                    let transient =
                        crate::alphacode_provider_core::retry::is_retryable_message(&detail);
                    if !matches!(&auth_mode, GeminiAuthMode::ApiKey(_))
                        || attempt + 1 >= max_attempts
                        || (!hard_quota && !transient)
                    {
                        return Err(error);
                    }
                    let Some((env_key, env_file)) = gemini_auth::api_key_source() else {
                        return Err(error);
                    };
                    let retry_after =
                        crate::alphacode_provider_core::retry_after::retry_after_from_error(&error);
                    let GeminiAuthMode::ApiKey(failed_key) = &auth_mode else {
                        return Err(error);
                    };
                    let next = if hard_quota {
                        crate::alphacode_provider_env::note_api_key_quota_error_for_key(
                            env_key,
                            env_file,
                            failed_key,
                            retry_after,
                        )
                    } else {
                        crate::alphacode_provider_env::note_api_key_transient_error_for_key(
                            env_key,
                            env_file,
                            failed_key,
                            retry_after,
                        )
                    };
                    let Some(next) = next else {
                        return Err(error);
                    };
                    if crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                        env_key, env_file,
                    )
                    .get(next)
                    .is_none()
                    {
                        return Err(error);
                    }
                    crate::alphacode_base::logging::info(
                        "Gemini API key failed; retrying with another configured key",
                    );
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Gemini request failed")))
    }

    async fn refresh_antigravity_gemini_models(&self) -> Vec<String> {
        let discovered = match antigravity_provider_meta::fetch_catalog_snapshot(&self.client).await
        {
            Ok(snapshot) if !snapshot.models.is_empty() => {
                antigravity_provider_meta::persist_catalog(&snapshot);
                filter_antigravity_gemini_models(
                    snapshot
                        .models
                        .into_iter()
                        .filter(|model| model.available)
                        .map(|model| model.id),
                )
            }
            _ => cached_antigravity_gemini_models(),
        };
        let models = if discovered.is_empty() {
            cached_antigravity_gemini_models()
        } else {
            discovered
        };
        if !models.is_empty()
            && let Ok(mut guard) = self.antigravity_gemini_models.write()
        {
            *guard = models.clone();
        }
        models
    }

    async fn get_or_init_antigravity_fallback(&self) -> Option<Arc<dyn Provider>> {
        if !antigravity_auth::has_cached_auth() {
            return None;
        }
        let mut guard = self.antigravity_fallback.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Some(Arc::clone(existing));
        }
        let provider = external::instantiate_external_provider(external::ANTIGRAVITY_RUNTIME)?;
        if antigravity_provider_meta::load_persisted_catalog().is_none() {
            let _ = provider.prefetch_models().await;
        }
        *guard = Some(Arc::clone(&provider));
        Some(provider)
    }

    async fn try_antigravity_fallback_complete(
        &self,
        requested_model: &str,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<Option<EventStream>> {
        let Some(antigravity) = self.get_or_init_antigravity_fallback().await else {
            return Ok(None);
        };
        let available = antigravity.available_models_display();
        let mapped_model = map_gemini_model_for_antigravity(requested_model, &available);
        antigravity.set_model(&mapped_model)?;
        let discovered_gemini = filter_antigravity_gemini_models(available);
        if !discovered_gemini.is_empty()
            && let Ok(mut guard) = self.antigravity_gemini_models.write()
        {
            *guard = discovered_gemini;
        }
        crate::alphacode_base::logging::warn(&format!(
            "Gemini Code Assist OAuth is retired for individual accounts; routing '{}' via Antigravity OAuth as '{}'",
            requested_model, mapped_model
        ));
        let stream = antigravity
            .complete(messages, tools, system, resume_session_id)
            .await?;
        Ok(Some(stream))
    }
}

impl Default for GeminiProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for GeminiProvider {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            model: self.model.clone(),
            state: self.state.clone(),
            fetched_models: self.fetched_models.clone(),
            code_assist_unsupported: self.code_assist_unsupported.clone(),
            antigravity_fallback: self.antigravity_fallback.clone(),
            antigravity_gemini_models: self.antigravity_gemini_models.clone(),
        }
    }
}

fn is_vpc_sc_error(err: &anyhow::Error) -> bool {
    err.to_string().contains("SECURITY_POLICY_VIOLATED")
}

/// HTTP client for Gemini requests.
///
/// Connection pooling is **enabled** (`pool_max_idle_per_host(4)`). The
/// previous configuration set it to `0`, which told reqwest to retain *no*
/// idle connections — so every Gemini request, and every retry, paid a fresh
/// TCP handshake, TLS handshake and HTTP/1.1 negotiation. That is 50-150ms of
/// setup against a 30-100ms RTT to Google, spent before the request body was
/// even sent.
///
/// `http1_only()` is kept: Google's generateContent endpoint is the path
/// this client talks to, and the explicit HTTP/1.1 negotiation matches the
/// upstream behaviour we depend on.
fn gemini_http_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
                .http1_only()
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(90))
                .pool_idle_timeout(Duration::from_secs(120))
                .pool_max_idle_per_host(4)
                .tcp_keepalive(Some(Duration::from_secs(30)))
                .build()
                .unwrap_or_else(|_| crate::alphacode_provider_core::shared_http_client())
        })
        .clone()
}

fn is_transient_gemini_transport_error(err: &reqwest::Error) -> bool {
    // Delegate to the shared transport classifier so Gemini recognizes the
    // same transient faults as every other provider (close_notify, connection
    // reset, DNS, HTTP/2 stream errors, ...), plus reqwest's structured
    // connect/timeout flags which don't always surface in the message text.
    err.is_connect()
        || err.is_timeout()
        || crate::alphacode_provider_core::is_transient_transport_error(&err.to_string())
}

fn is_gemini_model_not_found_error(err: &anyhow::Error) -> bool {
    let lower = format!("{err:#}").to_ascii_lowercase();
    lower.contains("http 404")
        || lower.contains("\"status\": \"not_found\"")
        || lower.contains("requested entity was not found")
}

/// Detect Google's "no longer supported for Gemini Code Assist for
/// individuals" error. When this fires, the Code Assist OAuth path is
/// retired for individual accounts and the user should migrate to Antigravity
/// OAuth or configure a Gemini Developer API key (`GEMINI_API_KEY`).
fn is_gemini_code_assist_unsupported_error(err: &anyhow::Error) -> bool {
    let lower = format!("{err:#}").to_ascii_lowercase();
    (lower.contains("no longer supported")
        && (lower.contains("gemini code assist") || lower.contains("antigravity.google")))
        || (lower.contains("migrate to the antigravity") && lower.contains("gemini"))
}

/// Build an actionable, failover-classifiable error when Google rejects
/// individual Gemini Code Assist OAuth (`"provider unavailable"` triggers
/// `FailoverDecision::RetryAndMarkUnavailable`).
fn code_assist_retired_error(err: anyhow::Error) -> anyhow::Error {
    if antigravity_auth::has_cached_auth() {
        err.context(
            "Gemini Code Assist OAuth provider unavailable: Google retired individual Gemini Code Assist OAuth. Switch to Antigravity (`/model antigravity:gemini-3-flash`) or set GEMINI_API_KEY (from https://aistudio.google.com/apikey) for the Gemini Developer API.",
        )
    } else {
        err.context(
            "Gemini Code Assist OAuth provider unavailable: Google retired individual Gemini Code Assist OAuth in favor of Antigravity. Run `alphacode login --provider antigravity` to use Gemini via Antigravity (including gemini-3.1-pro and gemini-3-flash), or set GEMINI_API_KEY (from https://aistudio.google.com/apikey) for the Gemini Developer API.",
        )
    }
}

const ANTIGRAVITY_GEMINI_PREFERRED_ORDER: &[&str] = &[
    "gemini-3.1-pro-high",
    "gemini-3.1-pro-low",
    "gemini-pro-agent",
    "gemini-3-flash",
    "gemini-3-flash-agent",
    "gemini-3.5-flash-lite",
    "gemini-3.1-flash-lite",
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.5-flash-thinking",
];

fn filter_antigravity_gemini_models(models: impl IntoIterator<Item = String>) -> Vec<String> {
    let raw: Vec<String> = models
        .into_iter()
        .map(|model| model.trim().to_string())
        .filter(|model| is_gemini_model_id(model))
        .collect();
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for preferred in ANTIGRAVITY_GEMINI_PREFERRED_ORDER {
        if raw.iter().any(|model| model == preferred) && seen.insert((*preferred).to_string()) {
            ordered.push((*preferred).to_string());
        }
    }
    let mut extras: Vec<String> = raw
        .into_iter()
        .filter(|model| seen.insert(model.clone()))
        .collect();
    extras.sort();
    ordered.extend(extras);
    ordered
}

fn cached_antigravity_gemini_models() -> Vec<String> {
    if let Some(catalog) = antigravity_provider_meta::load_persisted_catalog() {
        let models = filter_antigravity_gemini_models(
            catalog
                .models
                .into_iter()
                .filter(|model| model.available)
                .map(|model| model.id),
        );
        if !models.is_empty() {
            return models;
        }
    }
    filter_antigravity_gemini_models(
        antigravity_provider_meta::AVAILABLE_MODELS
            .iter()
            .map(|model| (*model).to_string()),
    )
}

fn map_gemini_model_for_antigravity(requested: &str, antigravity_models: &[String]) -> String {
    let pool = {
        let filtered = filter_antigravity_gemini_models(antigravity_models.iter().cloned());
        if filtered.is_empty() {
            filter_antigravity_gemini_models(
                antigravity_provider_meta::AVAILABLE_MODELS
                    .iter()
                    .map(|model| (*model).to_string()),
            )
        } else {
            filtered
        }
    };

    let trimmed = requested.trim();
    if let Some(exact) = pool
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(trimmed))
    {
        return exact.clone();
    }

    let without_preview = trimmed.strip_suffix("-preview").unwrap_or(trimmed);
    if let Some(exact) = pool
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(without_preview))
    {
        return exact.clone();
    }

    let lower = trimmed.to_ascii_lowercase();
    let preferences: &[&str] = if lower.contains("3.1-pro")
        || lower.contains("3-pro")
        || lower.contains("1.5-pro")
        || lower.ends_with("-pro")
        || lower.contains("-pro-")
    {
        &[
            "gemini-3.1-pro-high",
            "gemini-3.1-pro-low",
            "gemini-pro-agent",
            "gemini-2.5-pro",
            "gemini-3-flash",
        ]
    } else if lower.contains("flash-lite") || lower.contains("lite") {
        &[
            "gemini-3.1-flash-lite",
            "gemini-3.5-flash-lite",
            "gemini-2.5-flash-lite",
            "gemini-3-flash",
            "gemini-2.5-flash",
        ]
    } else if lower.contains("flash") {
        &[
            "gemini-3-flash",
            "gemini-3-flash-agent",
            "gemini-3.5-flash-lite",
            "gemini-3.1-flash-lite",
            "gemini-2.5-flash",
        ]
    } else {
        &[]
    };

    for preferred in preferences {
        if let Some(found) = pool
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(preferred))
        {
            return found.clone();
        }
    }

    pool.into_iter()
        .next()
        .unwrap_or_else(|| antigravity_provider_meta::DEFAULT_FALLBACK_MODEL.to_string())
}

#[cfg(test)]
#[path = "request_pressure_tests.rs"]
mod request_pressure_tests;

#[path = "provider_interface.rs"]
mod provider_interface;
