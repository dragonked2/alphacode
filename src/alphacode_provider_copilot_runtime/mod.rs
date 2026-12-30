//! GitHub Copilot provider runtime (direct API with bearer-token exchange,
//! tier detection, premium request modes), moved out of `alphacode-base` so
//! provider edits compile only this crate plus a binary relink instead of
//! rebuilding the base -> app-core -> tui spine. The binary's composition
//! root registers [`CopilotApiProvider`] with `crate::alphacode_base::provider::external`
//! at startup.

use crate::alphacode_base::auth::copilot as copilot_auth;
use crate::alphacode_message_types::{
    ContentBlock, Message as ChatMessage, Role, StreamEvent, ToolDefinition,
};
use crate::alphacode_provider_copilot::{
    COPILOT_API_VERSION, PersistedCatalog,
    add_max_token_parameter as add_copilot_max_token_parameter,
    build_messages as build_copilot_messages, build_tools as build_copilot_tools,
};
use crate::alphacode_provider_copilot::{DEFAULT_MODEL, FALLBACK_MODELS};
pub use crate::alphacode_provider_core::PremiumMode;
use crate::alphacode_provider_core::{EventStream, Provider};
use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogSource {
    None,
    Cached,
    Live,
}

/// Copilot API provider - uses GitHub Copilot's OpenAI-compatible API.
/// Authenticates via GitHub OAuth token, exchanges for Copilot bearer token,
/// and sends requests to api.githubcopilot.com.
pub struct CopilotApiProvider {
    client: reqwest::Client,
    model: Arc<RwLock<String>>,
    github_token: String,
    bearer_token: Arc<tokio::sync::RwLock<Option<copilot_auth::CopilotApiToken>>>,
    fetched_models: Arc<RwLock<Vec<String>>>,
    catalog_source: Arc<RwLock<CatalogSource>>,
    session_id: String,
    machine_id: String,
    init_ready: Arc<tokio::sync::Notify>,
    init_done: Arc<std::sync::atomic::AtomicBool>,
    premium_mode: Arc<std::sync::atomic::AtomicU8>,
    user_turn_count: Arc<std::sync::atomic::AtomicU64>,
    reasoning_effort: Arc<RwLock<Option<String>>>,
    created_at: std::time::Instant,
}

/// Reasoning efforts supported by Copilot's claude-sonnet-5 route,
/// per live `/models` capabilities (issue #558).
const SONNET5_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn copilot_model_supports_reasoning_effort(model: &str) -> bool {
    model == "claude-sonnet-5"
}

impl CopilotApiProvider {
    fn add_max_token_parameter(body: &mut Value, model: &str, max_tokens: u32) {
        add_copilot_max_token_parameter(body, model, max_tokens);
    }

    fn current_reasoning_effort(&self) -> Option<String> {
        self.reasoning_effort
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Add top-level `reasoning_effort` when set and the model supports it.
    fn add_reasoning_effort_parameter(&self, body: &mut Value, model: &str) {
        if !copilot_model_supports_reasoning_effort(model) {
            return;
        }
        if let Some(effort) = self.current_reasoning_effort() {
            body["reasoning_effort"] = json!(effort);
        }
    }

    fn persisted_catalog_path() -> Result<std::path::PathBuf> {
        Ok(crate::alphacode_base::storage::app_config_dir()?.join("copilot_models_cache.json"))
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
                "Failed to persist Copilot model catalog {}: {}",
                path.display(),
                error
            ));
        }
    }

    fn seed_cached_catalog(&self) {
        if let Some(catalog) = Self::load_persisted_catalog() {
            if let Ok(mut models) = self.fetched_models.try_write() {
                *models = catalog.models;
            }
            if let Ok(mut source) = self.catalog_source.try_write() {
                *source = CatalogSource::Cached;
            }
        }
    }

    fn model_catalog_detail_impl(&self) -> String {
        match self
            .catalog_source
            .try_read()
            .map(|g| *g)
            .unwrap_or(CatalogSource::None)
        {
            CatalogSource::Live => String::new(),
            CatalogSource::Cached => "cached live catalog".to_string(),
            CatalogSource::None => "catalog still loading".to_string(),
        }
    }

    pub fn new() -> Result<Self> {
        let github_token = copilot_auth::load_github_token()?;
        let model =
            std::env::var("ALPHACODE_COPILOT_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());

        let provider = Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(model)),
            github_token,
            bearer_token: Arc::new(tokio::sync::RwLock::new(None)),
            fetched_models: Arc::new(RwLock::new(Vec::new())),
            catalog_source: Arc::new(RwLock::new(CatalogSource::None)),
            session_id: Uuid::new_v4().to_string(),
            machine_id: Self::get_or_create_machine_id(),
            init_ready: Arc::new(tokio::sync::Notify::new()),
            init_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            premium_mode: Arc::new(std::sync::atomic::AtomicU8::new(Self::env_premium_mode())),
            user_turn_count: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            reasoning_effort: Arc::new(RwLock::new(None)),
            created_at: std::time::Instant::now(),
        };
        provider.seed_cached_catalog();
        Ok(provider)
    }

    pub fn has_credentials() -> bool {
        copilot_auth::has_copilot_credentials()
    }

    fn env_premium_mode() -> u8 {
        match std::env::var("ALPHACODE_COPILOT_PREMIUM").ok().as_deref() {
            Some("0") => PremiumMode::Zero as u8,
            Some("1") => PremiumMode::OnePerSession as u8,
            _ => PremiumMode::Normal as u8,
        }
    }

    pub fn new_with_token(github_token: String) -> Self {
        let model =
            std::env::var("ALPHACODE_COPILOT_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());

        let provider = Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(model)),
            github_token,
            bearer_token: Arc::new(tokio::sync::RwLock::new(None)),
            fetched_models: Arc::new(RwLock::new(Vec::new())),
            catalog_source: Arc::new(RwLock::new(CatalogSource::None)),
            session_id: Uuid::new_v4().to_string(),
            machine_id: Self::get_or_create_machine_id(),
            init_ready: Arc::new(tokio::sync::Notify::new()),
            init_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            premium_mode: Arc::new(std::sync::atomic::AtomicU8::new(Self::env_premium_mode())),
            user_turn_count: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            reasoning_effort: Arc::new(RwLock::new(None)),
            created_at: std::time::Instant::now(),
        };
        provider.seed_cached_catalog();
        provider
    }

    fn startup_prefetch_grace_ms() -> u64 {
        std::env::var("ALPHACODE_COPILOT_PREFETCH_STARTUP_GRACE_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(2000)
    }

    fn get_or_create_machine_id() -> String {
        let machine_id_path = dirs::home_dir()
            .unwrap_or_default()
            .join(".alphacode")
            .join("machine_id");
        if let Ok(id) = std::fs::read_to_string(&machine_id_path) {
            let id = id.trim().to_string();
            if !id.is_empty() {
                return id;
            }
        }
        let id = Uuid::new_v4().to_string().replace('-', "");
        let _ = std::fs::create_dir_all(machine_id_path.parent().unwrap_or(&machine_id_path));
        let _ = std::fs::write(&machine_id_path, &id);
        id
    }

    fn is_user_initiated_raw(messages: &[ChatMessage]) -> bool {
        for msg in messages.iter().rev() {
            if msg.role != Role::User {
                return true;
            }
            let has_tool_result = msg
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolResult { .. }));
            if has_tool_result {
                return false;
            }
            let is_text_only = msg
                .content
                .iter()
                .all(|block| matches!(block, ContentBlock::Text { .. }));
            if !is_text_only || msg.content.is_empty() {
                return true;
            }
            let is_system_reminder = msg.content.iter().any(|block| {
                if let ContentBlock::Text { text, .. } = block {
                    text.contains("<system-reminder>")
                } else {
                    false
                }
            });
            if is_system_reminder {
                continue;
            }
            return true;
        }
        true
    }

    fn is_user_initiated(&self, messages: &[ChatMessage]) -> bool {
        let raw = Self::is_user_initiated_raw(messages);
        if !raw {
            return false;
        }
        let mode = self.premium_mode.load(std::sync::atomic::Ordering::Relaxed);
        match mode {
            2 => false,
            1 => {
                let count = self
                    .user_turn_count
                    .load(std::sync::atomic::Ordering::Relaxed);
                count == 0
            }
            _ => true,
        }
    }

    pub fn set_premium_mode(&self, mode: PremiumMode) {
        self.premium_mode
            .store(mode as u8, std::sync::atomic::Ordering::Relaxed);
        if mode != PremiumMode::Normal {
            crate::alphacode_base::logging::info(&format!(
                "Copilot premium mode set to {:?}",
                mode
            ));
        }
    }

    pub fn get_premium_mode(&self) -> PremiumMode {
        match self.premium_mode.load(std::sync::atomic::Ordering::Relaxed) {
            1 => PremiumMode::OnePerSession,
            2 => PremiumMode::Zero,
            _ => PremiumMode::Normal,
        }
    }

    /// Detect the user's Copilot tier and set the best default model.
    /// Call this after construction. Fetches a bearer token and queries /models.
    /// If ALPHACODE_COPILOT_MODEL is set, this is a no-op (user override).
    pub async fn detect_tier_and_set_default(&self) {
        let detect_start = std::time::Instant::now();
        if std::env::var("ALPHACODE_COPILOT_MODEL").is_ok() {
            crate::alphacode_base::logging::info(
                "Copilot model overridden via ALPHACODE_COPILOT_MODEL, skipping tier detection",
            );
            self.mark_init_done();
            return;
        }

        let bearer_start = std::time::Instant::now();
        let bearer = match self.get_bearer_token().await {
            Ok(t) => t,
            Err(e) => {
                crate::alphacode_base::logging::info(&format!(
                    "Copilot tier detection: failed to get bearer token after {}ms: {}",
                    bearer_start.elapsed().as_millis(),
                    e
                ));
                self.mark_init_done();
                return;
            }
        };

        let fetch_start = std::time::Instant::now();
        match copilot_auth::fetch_available_models(&self.client, &bearer).await {
            Ok(models) => {
                let picker_models: Vec<String> = models
                    .iter()
                    .filter(|m| m.model_picker_enabled)
                    .map(|m| m.id.clone())
                    .collect();
                let all_ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                let default = copilot_auth::choose_default_model(&models);
                crate::alphacode_base::logging::info(&format!(
                    "Copilot tier detection: bearer={}ms, fetch_models={}ms, total={}ms, {} total, {} picker-enabled, default -> {}. Picker: [{}]. All: [{}]",
                    bearer_start.elapsed().as_millis(),
                    fetch_start.elapsed().as_millis(),
                    detect_start.elapsed().as_millis(),
                    all_ids.len(),
                    picker_models.len(),
                    default,
                    picker_models.join(", "),
                    all_ids.join(", ")
                ));
                if let Ok(mut m) = self.model.try_write() {
                    *m = default;
                }
                let display_models = if picker_models.is_empty() {
                    all_ids
                } else {
                    picker_models
                };
                if let Ok(mut fm) = self.fetched_models.try_write() {
                    *fm = display_models;
                }
                if let Ok(mut source) = self.catalog_source.try_write() {
                    *source = CatalogSource::Live;
                }
                Self::persist_catalog(
                    &self
                        .fetched_models
                        .try_read()
                        .map(|models| models.clone())
                        .unwrap_or_default(),
                );
            }
            Err(e) => {
                crate::alphacode_base::logging::info(&format!(
                    "Copilot tier detection: bearer={}ms, fetch_models={}ms, total={}ms, failed to fetch models: {}",
                    bearer_start.elapsed().as_millis(),
                    fetch_start.elapsed().as_millis(),
                    detect_start.elapsed().as_millis(),
                    e
                ));
            }
        }
        self.mark_init_done();
    }

    fn mark_init_done(&self) {
        self.init_done
            .store(true, std::sync::atomic::Ordering::Release);
        self.init_ready.notify_waiters();
        crate::alphacode_base::bus::Bus::global().publish_models_updated();
    }

    pub fn complete_init_without_tier_detection(&self) {
        self.mark_init_done();
    }

    async fn wait_for_init(&self) {
        if self.init_done.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let notified = self.init_ready.notified();
        if self.init_done.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        notified.await;
    }

    /// Get a valid Copilot bearer token, refreshing if expired
    async fn get_bearer_token(&self) -> Result<String> {
        {
            let guard = self.bearer_token.read().await;
            if let Some(ref token) = *guard
                && !token.is_expired()
            {
                return Ok(token.token.clone());
            }
        }

        // Need to refresh
        let new_token =
            copilot_auth::exchange_github_token(&self.client, &self.github_token).await?;
        let token_str = new_token.token.clone();
        *self.bearer_token.write().await = Some(new_token);
        Ok(token_str)
    }

    /// Check if an error indicates token expiration
    fn is_auth_error(status: reqwest::StatusCode) -> bool {
        status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN
    }

    /// Build OpenAI-compatible messages array from our message format.
    fn build_messages(system: &str, messages: &[ChatMessage]) -> Vec<Value> {
        build_copilot_messages(system, messages)
    }

    /// Build OpenAI-compatible tools array.
    fn build_tools(tools: &[ToolDefinition]) -> Vec<Value> {
        build_copilot_tools(tools)
    }

    /// Send a streaming request to Copilot API with retry logic
    async fn stream_request(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
        is_user_initiated: bool,
        tx: mpsc::Sender<Result<StreamEvent>>,
    ) {
        use crate::alphacode_message_types::ConnectionPhase;

        self.wait_for_init().await;
        let model = self
            .model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let max_tokens: u32 = 32_768;
        let initiator = if is_user_initiated { "user" } else { "agent" };

        const RETRY_BASE_DELAY_MS: u64 = 1000;
        let mut last_error: Option<anyhow::Error> = None;
        let mut attempted_auth_refresh = false;
        let mut next_retry_delay = None;

        let max_attempts = crate::alphacode_provider_core::retry::stream_max_attempts();
        for attempt in 0..max_attempts {
            if tx.is_closed() {
                return;
            }
            if attempt > 0 {
                let delay = crate::alphacode_provider_core::retry_after::retry_delay(
                    attempt,
                    RETRY_BASE_DELAY_MS,
                    next_retry_delay.take(),
                );
                crate::alphacode_base::logging::info(&format!(
                    "Retrying Copilot API request (attempt {}/{}) after {}ms",
                    attempt + 1,
                    max_attempts,
                    delay.as_millis()
                ));
                let _ = tx
                    .send(Ok(StreamEvent::ConnectionPhase {
                        phase: ConnectionPhase::Retrying {
                            attempt: attempt + 1,
                            max: max_attempts,
                        },
                    }))
                    .await;
                if !crate::alphacode_provider_core::retry::wait_for_stream_retry(&tx, delay).await {
                    return;
                }
            }

            crate::alphacode_base::logging::info(&format!(
                "Copilot request: X-Initiator={} model={}",
                initiator, model
            ));

            let bearer_token = match self.get_bearer_token().await {
                Ok(t) => t,
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            };

            let mut body = json!({
                "model": model,
                "messages": messages,
                "stream": true,
            });
            Self::add_max_token_parameter(&mut body, &model, max_tokens);
            self.add_reasoning_effort_parameter(&mut body, &model);

            if !tools.is_empty() {
                body["tools"] = json!(tools);
            }
            crate::alphacode_provider_core::sanitize_wire_value(&mut body);

            let request_id = Uuid::new_v4().to_string();

            // Retries use a fresh unpooled client: the fault that broke
            // attempt N (e.g. TLS BadRecordMac from a corrupting middlebox)
            // may also have poisoned other idle pooled connections opened
            // through the same path, so reusing the shared pool can fail
            // identically. A fresh client guarantees a new TCP+TLS connection.
            let attempt_client = if attempt == 0 {
                self.client.clone()
            } else {
                crate::alphacode_provider_core::fresh_transport_client()
            };

            let request = attempt_client
                .post(format!(
                    "{}/chat/completions",
                    copilot_auth::COPILOT_API_BASE
                ))
                .header("Authorization", format!("Bearer {}", bearer_token))
                .header("Editor-Version", copilot_auth::EDITOR_VERSION)
                .header("Editor-Plugin-Version", copilot_auth::EDITOR_PLUGIN_VERSION)
                .header(
                    "Copilot-Integration-Id",
                    copilot_auth::COPILOT_INTEGRATION_ID,
                )
                .header("Content-Type", "application/json")
                .header("X-Initiator", initiator)
                .header("X-Request-Id", &request_id)
                .header("Openai-Intent", "conversation-panel")
                .header("Openai-Organization", "github-copilot")
                .header("X-GitHub-Api-Version", COPILOT_API_VERSION)
                .header("Vscode-Sessionid", &self.session_id)
                .header("Vscode-Machineid", &self.machine_id)
                .json(&body);
            let resp =
                crate::alphacode_provider_core::transport::send_stream_request(request).await;

            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    // Full anyhow chain ({:#}) so a `.context(...)`-wrapped
                    // transport cause (e.g. TLS BadRecordMac) is visible to the
                    // retry classifier.
                    let error_str = format!("{e:#}").to_lowercase();
                    if is_retryable_error(&error_str) && attempt + 1 < max_attempts {
                        crate::alphacode_base::logging::info(&format!(
                            "Transient Copilot error, will retry: {}",
                            e
                        ));
                        last_error = Some(anyhow::anyhow!("Copilot API request failed: {}", e));
                        continue;
                    }
                    let _ = tx
                        .send(Err(anyhow::anyhow!("Copilot API request failed: {}", e)))
                        .await;
                    return;
                }
            };

            let status = resp.status();

            // On auth error, invalidate token and retry once
            if Self::is_auth_error(status) && !attempted_auth_refresh {
                attempted_auth_refresh = true;
                *self.bearer_token.write().await = None;
                crate::alphacode_base::logging::info("Copilot bearer token expired, refreshing...");
                last_error = Some(anyhow::anyhow!("Copilot auth error (HTTP {})", status));
                continue;
            }

            if !status.is_success() {
                use crate::alphacode_provider_core::retry_after::{
                    error_with_retry_after, requires_manual_retry, retry_after,
                    retry_after_from_error,
                };
                let hint = retry_after(resp.headers());
                let body = crate::alphacode_base::util::http_error_body(resp, "HTTP error").await;
                let error = error_with_retry_after(
                    format!("Copilot API error (HTTP {status}): {body}"),
                    hint,
                );
                let retryable = status.as_u16() != 429 && is_retryable_error(&format!("{error:#}"));
                if retryable && attempt + 1 < max_attempts && !requires_manual_retry(&error) {
                    next_retry_delay = retry_after_from_error(&error);
                    last_error = Some(error);
                    continue;
                }
                let error = if retryable && attempt + 1 == max_attempts {
                    crate::alphacode_provider_core::retry::stream_retry_limit_reached(
                        error,
                        max_attempts,
                    )
                } else {
                    error
                };
                let _ = tx.send(Err(error)).await;
                return;
            }

            // Send connection type event
            let _ = tx
                .send(Ok(StreamEvent::ConnectionType {
                    connection: format!("copilot-api ({})", model),
                }))
                .await;

            // Keep streamed output available for turn-level continuation.
            let (attempt_tx, attempt_guard) =
                crate::alphacode_provider_core::attempt_tracker::track_attempt_output(tx.clone());

            // Process SSE stream - returns Err on timeout/stream errors
            match self.process_sse_stream(resp, attempt_tx).await {
                Ok(()) => {
                    let _ = attempt_guard.finish().await;
                    return;
                }
                Err(e) => {
                    let saw_output = attempt_guard.finish().await;
                    // An interrupted generation belongs to the turn recovery path.
                    if saw_output {
                        let _ = tx.send(Err(e)).await;
                        return;
                    }
                    // Full anyhow chain ({:#}) so a `.context(...)`-wrapped
                    // transport cause (e.g. TLS BadRecordMac) is visible to the
                    // retry classifier.
                    let error_str = format!("{e:#}").to_lowercase();
                    if is_retryable_error(&error_str) && attempt + 1 < max_attempts {
                        crate::alphacode_base::logging::info(&format!(
                            "Copilot stream failed (attempt {}/{}), will retry: {}",
                            attempt + 1,
                            max_attempts,
                            e
                        ));
                        last_error = Some(e);
                        continue;
                    }
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            }
        }

        // All retries exhausted
        if let Some(e) = last_error {
            let _ = tx
                .send(Err(anyhow::anyhow!(
                    "Copilot: failed after {} retries: {}",
                    max_attempts,
                    e
                )))
                .await;
        }
    }

    async fn process_sse_stream(
        &self,
        resp: reqwest::Response,
        tx: mpsc::Sender<Result<StreamEvent>>,
    ) -> Result<()> {
        use futures::StreamExt;

        // Idle timeout between streamed chunks. Configurable via
        // `[provider] stream_idle_timeout_secs` / `ALPHACODE_STREAM_IDLE_TIMEOUT_SECS`
        // so slow reasoning models don't trip a premature timeout (issue #434).
        // Effort-scaled, like the other runtimes (see stream_timeout).
        let sse_chunk_timeout = crate::alphacode_base::provider::stream_idle_timeout_for_effort(
            self.current_reasoning_effort().as_deref(),
        );

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        // Offset of the first unconsumed byte in `buffer`. Lines are
        // consumed by advancing this cursor (with periodic compaction)
        // instead of copying the remaining buffer per line (audit W-33).
        let mut buffer_start = 0usize;
        let mut utf8 = crate::alphacode_core::util::Utf8StreamDecoder::new();
        let mut tool_calls = std::collections::BTreeMap::<u64, CopilotToolCall>::new();
        let mut stop_reason = None;
        let mut saw_done = false;
        let mut input_tokens: u64 = 0;
        let mut output_tokens: u64 = 0;
        let mut saw_any_data = false;

        'stream: loop {
            let chunk = match tokio::time::timeout(sse_chunk_timeout, stream.next()).await {
                Ok(Some(Ok(c))) => c,
                Ok(Some(Err(e))) => {
                    anyhow::bail!("Stream error: {}", e);
                }
                Ok(None) => break,
                Err(_) => {
                    crate::alphacode_base::logging::warn(&format!(
                        "Copilot SSE stream timed out (no data for {}s, saw_data={})",
                        sse_chunk_timeout.as_secs(),
                        saw_any_data
                    ));
                    anyhow::bail!(
                        "Stream read timeout: no data received for {} seconds",
                        sse_chunk_timeout.as_secs()
                    );
                }
            };
            saw_any_data = true;

            // Compact once per refill, rather than once per SSE line.
            if buffer_start > 0 && buffer_start >= buffer.len() / 2 {
                buffer.drain(..buffer_start);
                buffer_start = 0;
            }
            utf8.decode_into(&chunk, &mut buffer);

            // Process complete SSE lines
            while let Some(relative_end) = buffer[buffer_start..].find('\n') {
                let line_end = buffer_start + relative_end;
                let line = buffer[buffer_start..line_end]
                    .trim_end_matches('\r')
                    .to_string();
                buffer_start = line_end + 1;
                if buffer_start == buffer.len() {
                    buffer.clear();
                    buffer_start = 0;
                }

                if line.is_empty() || line.starts_with(':') {
                    continue;
                }

                if let Some(data) = crate::alphacode_base::util::sse_data_line(&line) {
                    if data.trim() == "[DONE]" {
                        saw_done = true;
                        break 'stream;
                    }

                    let parsed: Value = match serde_json::from_str(data) {
                        Ok(v) => v,
                        Err(error) => anyhow::bail!("Invalid Copilot SSE JSON: {error}"),
                    };

                    // Extract usage if present
                    if let Some(usage) = parsed.get("usage") {
                        input_tokens = usage
                            .get("prompt_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        output_tokens = usage
                            .get("completion_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                    }

                    // Process choices
                    if let Some(choices) = parsed.get("choices").and_then(|c| c.as_array()) {
                        for choice in choices {
                            if stop_reason.is_some() {
                                continue;
                            }
                            if let Some(delta) = choice.get("delta") {
                                if let Some(content) = delta.get("content").and_then(Value::as_str)
                                    && !content.is_empty()
                                    && tx
                                        .send(Ok(StreamEvent::TextDelta(content.to_string())))
                                        .await
                                        .is_err()
                                {
                                    return Ok(());
                                }
                                if let Some(calls) =
                                    delta.get("tool_calls").and_then(Value::as_array)
                                {
                                    for call in calls {
                                        let index = call.get("index").and_then(Value::as_u64);
                                        // A single unindexed call comes from older compatible servers.
                                        let index = match index {
                                            Some(index) => index,
                                            None if calls.len() == 1
                                                && tool_calls.keys().all(|&index| index == 0) =>
                                            {
                                                0
                                            }
                                            None => anyhow::bail!(
                                                "Copilot returned an ambiguous tool-call delta without an index"
                                            ),
                                        };
                                        tool_calls.entry(index).or_default().apply_delta(call)?;
                                    }
                                }
                            }
                            if let Some(finish) =
                                choice.get("finish_reason").and_then(Value::as_str)
                                && !finish.trim().is_empty()
                            {
                                stop_reason = Some(
                                    match finish {
                                        "stop" => "end_turn",
                                        "tool_calls" => "tool_use",
                                        "length" => "max_tokens",
                                        other => other,
                                    }
                                    .to_string(),
                                );
                            }
                        }
                    }
                }
            }

            // Whatever remains has no line delimiter yet: cap it so a
            // delimiter-free trickle cannot grow the buffer without
            // bound (audit W-01).
            crate::alphacode_provider_core::ensure_sse_incomplete_within_cap(
                buffer.len() - buffer_start,
            )?;
        }

        if !saw_done && (stop_reason.is_none() || !buffer[buffer_start..].trim().is_empty()) {
            anyhow::bail!(crate::alphacode_provider_core::turn_stream::INCOMPLETE_STREAM);
        }
        if tool_calls
            .values()
            .any(|call| call.id.is_empty() || call.name.is_empty())
        {
            anyhow::bail!("Copilot returned a tool call without an ID or name");
        }
        for call in tool_calls.into_values() {
            if tx
                .send(Ok(StreamEvent::ToolUseStart {
                    id: call.id,
                    name: call.name,
                }))
                .await
                .is_err()
                || tx
                    .send(Ok(StreamEvent::ToolInputDelta(call.arguments)))
                    .await
                    .is_err()
                || tx.send(Ok(StreamEvent::ToolUseEnd)).await.is_err()
            {
                return Ok(());
            }
        }
        if input_tokens > 0 || output_tokens > 0 {
            let _ = tx
                .send(Ok(StreamEvent::TokenUsage {
                    input_tokens: Some(input_tokens),
                    output_tokens: Some(output_tokens),
                    cache_creation_input_tokens: None,
                    cache_read_input_tokens: None,
                }))
                .await;
        }
        crate::alphacode_base::copilot_usage::record_request(input_tokens, output_tokens, true);
        let _ = tx.send(Ok(StreamEvent::MessageEnd { stop_reason })).await;
        Ok(())
    }
}

#[derive(Default)]
struct CopilotToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl CopilotToolCall {
    fn apply_delta(&mut self, delta: &Value) -> Result<()> {
        if let Some(id) = delta
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            if !self.id.is_empty() && self.id != id {
                anyhow::bail!("Copilot reused a tool-call index for a different ID");
            }
            self.id = id.to_string();
        }
        if let Some(function) = delta.get("function") {
            if let Some(name) = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            {
                if !self.name.is_empty() && self.name != name {
                    anyhow::bail!("Copilot changed the name of an in-progress tool call");
                }
                self.name = name.to_string();
            }
            if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                crate::alphacode_provider_core::push_capped_tool_argument(
                    &mut self.arguments,
                    arguments,
                )
                .map_err(anyhow::Error::msg)?;
            }
        }
        Ok(())
    }
}

/// Check if an error is transient and should be retried.
///
/// Delegates the heavy lifting to the unified
/// [`crate::alphacode_provider_core::retry::is_retryable_message`] classifier so
/// every provider agrees on what counts as transient. We keep the
/// Copilot-specific stream-read-timeout match because it surfaces only on the
/// streaming transport path.
fn is_retryable_error(error_str: &str) -> bool {
    crate::alphacode_provider_core::retry::is_retryable_message(error_str)
}

#[async_trait]
impl Provider for CopilotApiProvider {
    async fn complete(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.wait_for_init().await;

        self.get_bearer_token().await.map_err(|e| {
            crate::alphacode_base::logging::warn(&format!(
                "Copilot bearer token acquisition failed (will trigger fallback): {}",
                e
            ));
            e
        })?;

        let is_user_initiated = self.is_user_initiated(messages);
        if is_user_initiated {
            self.user_turn_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let built_messages = Self::build_messages(system, messages);
        let built_tools = Self::build_tools(tools);
        let model_for_fingerprint = self.model();
        if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
            let mut canonical_payload = json!({
                "model": &model_for_fingerprint,
                "messages": &built_messages,
                "tools": &built_tools,
            });
            Self::add_max_token_parameter(
                &mut canonical_payload,
                &model_for_fingerprint,
                32_768u32,
            );
            self.add_reasoning_effort_parameter(&mut canonical_payload, &model_for_fingerprint);
            let system_value = built_messages
                .first()
                .filter(|message| {
                    message.get("role").and_then(|role| role.as_str()) == Some("system")
                })
                .cloned();
            let tools_value = if built_tools.is_empty() {
                None
            } else {
                Some(Value::Array(built_tools.clone()))
            };
            crate::alphacode_provider_core::fingerprint::log_provider_canonical_input(
                "copilot",
                &model_for_fingerprint,
                "chat_completions",
                &canonical_payload,
                &built_messages,
                system_value.as_ref(),
                tools_value.as_ref(),
                Some(built_tools.len()),
                &[("user_initiated", is_user_initiated.to_string())],
            );
        }

        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(100);

        let provider = CopilotApiProvider {
            client: self.client.clone(),
            model: self.model.clone(),
            github_token: self.github_token.clone(),
            bearer_token: self.bearer_token.clone(),
            fetched_models: self.fetched_models.clone(),
            catalog_source: self.catalog_source.clone(),
            session_id: self.session_id.clone(),
            machine_id: self.machine_id.clone(),
            init_ready: self.init_ready.clone(),
            init_done: self.init_done.clone(),
            premium_mode: self.premium_mode.clone(),
            user_turn_count: self.user_turn_count.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            created_at: self.created_at,
        };

        let cancelled = tx.clone();
        crate::alphacode_provider_core::request_audit::spawn_stream(cancelled, async move {
            provider
                .stream_request(built_messages, built_tools, is_user_initiated, tx)
                .await;
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn name(&self) -> &str {
        "copilot"
    }

    fn model(&self) -> String {
        self.model
            .try_read()
            .map(|m| m.clone())
            .unwrap_or_else(|_| DEFAULT_MODEL.to_string())
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Copilot model cannot be empty");
        }
        if trimmed.contains("[1m]") {
            anyhow::bail!(
                "1M context window models are not supported via Copilot. Use the Anthropic API directly."
            );
        }
        if let Ok(mut current) = self.model.try_write() {
            *current = trimmed.to_string();
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Cannot change model while a request is in progress"
            ))
        }
    }

    fn available_models(&self) -> Vec<&'static str> {
        FALLBACK_MODELS.to_vec()
    }

    fn available_models_display(&self) -> Vec<String> {
        if let Ok(models) = self.fetched_models.read()
            && !models.is_empty()
        {
            return models.clone();
        }
        FALLBACK_MODELS
            .iter()
            .map(|model| model.to_string())
            .collect()
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        self.available_models_display()
    }

    async fn prefetch_models(&self) -> Result<()> {
        let grace_ms = Self::startup_prefetch_grace_ms();
        if self.created_at.elapsed().as_millis() < u128::from(grace_ms) {
            crate::alphacode_base::logging::info(&format!(
                "Skipping Copilot model prefetch during startup grace window ({}ms)",
                grace_ms
            ));
            return Ok(());
        }
        self.detect_tier_and_set_default().await;
        Ok(())
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn model_catalog_detail(&self) -> String {
        self.model_catalog_detail_impl()
    }

    fn set_premium_mode(&self, mode: PremiumMode) {
        CopilotApiProvider::set_premium_mode(self, mode);
    }

    fn premium_mode(&self) -> PremiumMode {
        CopilotApiProvider::get_premium_mode(self)
    }

    fn context_window(&self) -> usize {
        crate::alphacode_provider_core::context_limit_for_model_with_provider(
            &self.model(),
            Some(self.name()),
        )
        .unwrap_or(128_000)
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(CopilotApiProvider {
            client: self.client.clone(),
            model: Arc::new(RwLock::new(self.model())),
            github_token: self.github_token.clone(),
            bearer_token: self.bearer_token.clone(),
            fetched_models: self.fetched_models.clone(),
            catalog_source: self.catalog_source.clone(),
            session_id: self.session_id.clone(),
            machine_id: self.machine_id.clone(),
            init_ready: self.init_ready.clone(),
            init_done: self.init_done.clone(),
            premium_mode: self.premium_mode.clone(),
            user_turn_count: self.user_turn_count.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            created_at: self.created_at,
        })
    }

    fn reasoning_effort(&self) -> Option<String> {
        if !copilot_model_supports_reasoning_effort(&self.model()) {
            return None;
        }
        self.current_reasoning_effort()
    }

    fn set_reasoning_effort(&self, effort: &str) -> Result<()> {
        let model = self.model();
        if !copilot_model_supports_reasoning_effort(&model) {
            anyhow::bail!(
                "Reasoning effort is not supported for Copilot model '{}' (only claude-sonnet-5)",
                model
            );
        }
        let normalized = effort.trim().to_lowercase();
        if !SONNET5_EFFORTS.contains(&normalized.as_str()) {
            anyhow::bail!(
                "Unsupported reasoning effort '{}' for Copilot claude-sonnet-5. Supported: {}",
                effort,
                SONNET5_EFFORTS.join(", ")
            );
        }
        let mut guard = self
            .reasoning_effort
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(normalized);
        Ok(())
    }

    fn available_efforts(&self) -> Vec<&'static str> {
        if copilot_model_supports_reasoning_effort(&self.model()) {
            SONNET5_EFFORTS.to_vec()
        } else {
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_message(role: Role, text: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn reasoning_effort_is_supported_only_for_sonnet_5() {
        assert!(copilot_model_supports_reasoning_effort("claude-sonnet-5"));
        assert!(!copilot_model_supports_reasoning_effort(
            "claude-sonnet-4.6"
        ));
        assert!(!copilot_model_supports_reasoning_effort("gpt-5.4"));
        assert_eq!(SONNET5_EFFORTS, ["low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn max_token_parameter_name_depends_on_the_model_family() {
        // GPT-5 routes take `max_completion_tokens`; everything else
        // takes the classic `max_tokens`.
        let mut body = json!({});
        CopilotApiProvider::add_max_token_parameter(&mut body, "gpt-5.4", 1024);
        assert_eq!(body["max_completion_tokens"], json!(1024));
        assert!(body.get("max_tokens").is_none());

        let mut body = json!({});
        CopilotApiProvider::add_max_token_parameter(&mut body, "claude-sonnet-4.6", 2048);
        assert_eq!(body["max_tokens"], json!(2048));
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn build_messages_puts_system_first_and_maps_roles() {
        let messages = vec![
            text_message(Role::User, "hello"),
            text_message(Role::Assistant, "hi there"),
        ];
        let built = CopilotApiProvider::build_messages("be brief", &messages);
        assert_eq!(built.len(), 3);
        assert_eq!(built[0]["role"], json!("system"));
        assert_eq!(built[0]["content"], json!("be brief"));
        assert_eq!(built[1]["role"], json!("user"));
        assert_eq!(built[1]["content"], json!("hello"));
        assert_eq!(built[2]["role"], json!("assistant"));
        assert_eq!(built[2]["content"], json!("hi there"));

        // An empty system prompt produces no system entry at all.
        let built = CopilotApiProvider::build_messages("", &messages);
        assert_eq!(built.len(), 2);
        assert_eq!(built[0]["role"], json!("user"));
    }

    #[test]
    fn build_messages_pairs_tool_calls_with_their_results() {
        let assistant = ChatMessage {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call-1".to_string(),
                name: "read".to_string(),
                input: json!({ "path": "src/lib.rs" }),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        };
        let result = ChatMessage {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "call-1".to_string(),
                content: "file body".to_string(),
                is_error: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        };
        let built = CopilotApiProvider::build_messages("", &[assistant, result]);
        let assistant_entry = built
            .iter()
            .find(|entry| entry["role"] == json!("assistant"))
            .expect("assistant entry");
        assert_eq!(
            assistant_entry["tool_calls"][0]["function"]["name"],
            json!("read")
        );
        let tool_entry = built
            .iter()
            .find(|entry| entry["role"] == json!("tool"))
            .expect("tool entry");
        assert_eq!(tool_entry["tool_call_id"], json!("call-1"));
        assert_eq!(tool_entry["content"], json!("file body"));
    }

    #[test]
    fn build_tools_uses_the_openai_function_shape() {
        let tools = vec![ToolDefinition {
            name: "bash".to_string(),
            description: "Run a command".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        }];
        let built = CopilotApiProvider::build_tools(&tools);
        assert_eq!(built.len(), 1);
        assert_eq!(built[0]["type"], json!("function"));
        assert_eq!(built[0]["function"]["name"], json!("bash"));
        assert_eq!(built[0]["function"]["description"], json!("Run a command"));
        assert_eq!(
            built[0]["function"]["parameters"],
            json!({ "type": "object", "properties": {} })
        );
        assert!(CopilotApiProvider::build_tools(&[]).is_empty());
    }

    #[test]
    fn user_initiated_detection_distinguishes_prompts_from_tool_results() {
        // No messages at all, and a plain user prompt, are user-initiated.
        assert!(CopilotApiProvider::is_user_initiated_raw(&[]));
        assert!(CopilotApiProvider::is_user_initiated_raw(&[text_message(
            Role::User,
            "do the thing"
        )]));
        // A trailing tool result is the agent continuing, not a new prompt.
        let tool_result = ChatMessage {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "call-1".to_string(),
                content: "output".to_string(),
                is_error: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        };
        assert!(!CopilotApiProvider::is_user_initiated_raw(&[tool_result]));
    }

    #[test]
    fn auth_error_statuses_are_401_and_403_only() {
        assert!(CopilotApiProvider::is_auth_error(
            reqwest::StatusCode::UNAUTHORIZED
        ));
        assert!(CopilotApiProvider::is_auth_error(
            reqwest::StatusCode::FORBIDDEN
        ));
        assert!(!CopilotApiProvider::is_auth_error(reqwest::StatusCode::OK));
        assert!(!CopilotApiProvider::is_auth_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS
        ));
    }

    #[test]
    fn tool_call_deltas_accumulate_and_conflicts_are_rejected() {
        let mut call = CopilotToolCall::default();
        call.apply_delta(
            &json!({ "id": "call-1", "function": { "name": "read", "arguments": "{\"pa" } }),
        )
        .expect("first delta");
        call.apply_delta(&json!({ "function": { "arguments": "th\": \"x\"}" } }))
            .expect("continuation delta");
        assert_eq!(call.id, "call-1");
        assert_eq!(call.name, "read");
        assert_eq!(call.arguments, "{\"path\": \"x\"}");

        // Reusing the index for a different id or name is a hard error.
        let mut call = CopilotToolCall::default();
        call.apply_delta(&json!({ "id": "call-1", "function": { "name": "read" } }))
            .expect("first delta");
        assert!(
            call.apply_delta(&json!({ "id": "call-2" })).is_err(),
            "a conflicting id must be rejected"
        );
        assert!(
            call.apply_delta(&json!({ "function": { "name": "write" } }))
                .is_err(),
            "a conflicting name must be rejected"
        );
    }
}
