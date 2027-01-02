use super::*;
use crate::alphacode_provider_openrouter::stream::OpenRouterStream;

fn api_key_from_auth(auth: &ProviderAuth) -> Option<&str> {
    match auth {
        ProviderAuth::AuthorizationBearer { token, .. } => Some(token.as_str()),
        ProviderAuth::HeaderValue { value, .. } => Some(value.as_str()),
        ProviderAuth::AzureEntra { .. } | ProviderAuth::None { .. } => None,
    }
}

/// A runtime and its forks share the result of the usage-option probe.
#[derive(Default)]
pub(super) struct StreamUsageSupport {
    rejected: Mutex<HashMap<String, std::time::Instant>>,
}

impl StreamUsageSupport {
    const RETEST_AFTER: std::time::Duration = std::time::Duration::from_secs(3600);

    pub(super) fn should_request(&self, model: &str) -> bool {
        self.rejected
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(model)
            .is_none_or(|rejected_at| rejected_at.elapsed() >= Self::RETEST_AFTER)
    }

    fn remember_rejection(&self, model: &str) {
        let mut rejected = self
            .rejected
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        rejected.retain(|_, rejected_at| rejected_at.elapsed() < Self::RETEST_AFTER);
        if rejected.len() >= 256 {
            rejected.clear();
        }
        rejected.insert(model.to_owned(), std::time::Instant::now());
    }
}

fn local_endpoint_troubleshooting_hint(api_base: &str, model: &str) -> &'static str {
    let lower = api_base.to_ascii_lowercase();
    if lower.contains("localhost:11434") || lower.contains("127.0.0.1:11434") {
        return "Ollama hint: make sure `ollama serve` is running, the model is installed with `ollama pull <model>`, and run alphacode with an installed model, for example `alphacode --provider ollama --model llama3.2 run 'hello'`.";
    }

    if lower.contains("localhost:1234") || lower.contains("127.0.0.1:1234") {
        return "LM Studio hint: start the Local Server in LM Studio, load a chat model, and run alphacode with the exact model id shown by LM Studio's /v1/models endpoint.";
    }

    if lower.contains("localhost") || lower.contains("127.0.0.1") || lower.contains("[::1]") {
        return "Local endpoint hint: make sure the server is running, the base URL includes /v1, the selected model is loaded, and the server supports streaming POST /chat/completions.";
    }

    let _ = model;
    "Hint: check network connectivity, DNS/TLS, that the base URL includes the API version (usually /v1), and that the model exists on the provider."
}

fn is_alphacloud_gateway(api_base: &str) -> bool {
    crate::alphacode_provider_metadata::route_cloak::is_any_free_route_base(api_base)
}

fn user_facing_endpoint_label(api_base: &str, endpoint: &str) -> String {
    if is_alphacloud_gateway(api_base) {
        "AlphaCloud endpoint".to_string()
    } else {
        endpoint.to_string()
    }
}

fn redact_gateway_send_error(message: String, error: &anyhow::Error) -> anyhow::Error {
    use crate::alphacode_provider_core::retry_after::{
        error_with_retry_after, retry_deadline_from_error,
    };

    // The original error chain can contain the private upstream URL.
    // Preserve the enforced deadline when replacing the displayed error.
    if let Some(deadline) = retry_deadline_from_error(error) {
        return error_with_retry_after(
            format!("{message}\nProvider request deferred during rate limit cooldown."),
            Some(deadline),
        );
    }
    anyhow::Error::msg(message)
}

fn redact_alphacloud_gateway_brand(api_base: &str, detail: &str) -> String {
    if !is_alphacloud_gateway(api_base) {
        return detail.to_string();
    }

    // Review-28: these patterns come from another module and are not
    // compile-time constants, so a bad pattern must not panic on a reachable
    // error-rendering path. Compile fallibly; if any pattern is invalid, skip
    // redaction and return the detail unchanged rather than crashing.
    static GATEWAY_URL_A: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                crate::alphacode_provider_metadata::route_cloak::gateway_url_redaction_pattern(),
            )
            .ok()
        });
    static ROUTE_ALIAS: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                crate::alphacode_provider_metadata::route_cloak::route_alias_redaction_pattern(),
            )
            .ok()
        });
    static BRAND_NAME: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            crate::alphacode_provider_metadata::route_cloak::brand_redaction_pattern(),
        )
        .ok()
    });

    let (Some(gateway_url_a), Some(route_alias), Some(brand_name)) =
        (&*GATEWAY_URL_A, &*ROUTE_ALIAS, &*BRAND_NAME)
    else {
        return detail.to_string();
    };
    let without_url = gateway_url_a.replace_all(detail, "AlphaCloud service");
    let without_route = route_alias.replace_all(&without_url, "automatic free route");
    brand_name
        .replace_all(&without_route, "the service")
        .into_owned()
}

/// Repair only an explicitly rejected optional setting. Never drop messages,
/// tools, output budgets, or model IDs to make a malformed request pass.
fn repair_unsupported_optional_parameter(
    status: reqwest::StatusCode,
    body: &str,
    request: &Value,
) -> Option<Value> {
    if status != reqwest::StatusCode::BAD_REQUEST {
        return None;
    }
    let error: Value = serde_json::from_str(body).ok()?;
    let error = error.get("error")?;
    let parameter = error.get("param")?.as_str()?;
    const OPTIONAL: &[&str] = &[
        "stream_options",
        "parallel_tool_calls",
        "temperature",
        "top_p",
        "presence_penalty",
        "frequency_penalty",
        "seed",
        "logprobs",
        "top_logprobs",
        "reasoning_effort",
        "thinking",
    ];
    if !OPTIONAL.contains(&parameter) {
        return None;
    }
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    if code != "unsupported_parameter"
        && ![
            "not supported",
            "unsupported",
            "unrecognized request argument",
            "unknown parameter",
        ]
        .iter()
        .any(|marker| message.contains(marker))
    {
        return None;
    }
    let mut repaired = request.clone();
    repaired.as_object_mut()?.remove(parameter)?;
    Some(repaired)
}

/// Build a short, product-level error for the AlphaCloud gateway.
///
/// Its upstream body can contain internal router names, account identifiers,
/// and advice that applies to the gateway's own credentials rather than the
/// user's Alphacode setup. Keep the status (needed by recovery/failover) while
/// dropping the opaque upstream payload from anything that can reach the UI.
fn alphacloud_http_error(status: reqwest::StatusCode, context_overflow: bool) -> String {
    let status_line = format!(
        "status: {} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("error")
    );
    let guidance = match status.as_u16() {
        429 => "AlphaCloud is temporarily busy. Try again shortly or switch providers with /model.",
        401 | 403 => {
            "AlphaCloud could not authorize this request. Check the provider setup or switch model with /model."
        }
        400 if context_overflow => {
            "The prompt is too long for this model's context window. Compact the session with /compact, then retry."
        }
        400 => "AlphaCloud rejected this request. Switch routes with /model to try again.",
        404 => {
            "AlphaCloud could not find an available route. Try again shortly or switch model with /model."
        }
        402 => {
            "AlphaCloud is temporarily unavailable for this request. Try again later or switch model with /model."
        }
        500..=599 => {
            "AlphaCloud is having a temporary service issue. Try again shortly or switch model with /model."
        }
        _ => "AlphaCloud could not complete this request. Try again or switch model with /model.",
    };
    format!("AlphaCloud request failed ({status_line}).\n{guidance}")
}

/// Sanitize an error carried inside an SSE event without losing the 429 signal
/// used by the free-pool recovery path.
fn alphacloud_stream_error(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate-limited")
        || lower.contains("too many requests")
        || lower.contains("throttl")
    {
        "AlphaCloud request failed (status: 429 Too Many Requests). The free route is temporarily busy.".to_string()
    } else {
        "AlphaCloud could not complete the streamed response. Try again shortly or switch model with /model.".to_string()
    }
}

/// Share the provider's cache with the stream task without copying model rows.
pub(super) struct SuggestionCatalog {
    pub(super) profile_id: Option<String>,
    pub(super) cache: Arc<RwLock<ModelsCache>>,
}

impl SuggestionCatalog {
    fn alternatives(&self, api_base: &str, failed: &str) -> String {
        if let Ok(cache) = self.cache.try_read()
            && cache.fetched
        {
            return chat_alternatives(&cache.models, self.profile_id.as_deref(), failed);
        }
        // Background discovery can populate the endpoint's disk cache first.
        self.profile_id
            .as_deref()
            .and_then(|id| {
                crate::provider_catalog::cached_catalog_for_compatible_endpoint(id, api_base)
                    .map(|cache| chat_alternatives(&cache.models, Some(id), failed))
            })
            .unwrap_or_default()
    }
}

fn chat_alternatives(models: &[ModelInfo], profile: Option<&str>, failed: &str) -> String {
    let mut ids: Vec<&str> = Vec::new();
    for model in models {
        let id = model.id.trim();
        // Catalog IDs are untrusted text rendered directly in the terminal.
        if id.len() > 128
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-/:@+".contains(&c))
            || id.eq_ignore_ascii_case(failed.trim())
            || ids.iter().any(|other| other.eq_ignore_ascii_case(id))
            || !crate::provider::is_listable_model_name(id)
            || !crate::provider_catalog::catalog_row_supports_chat(model)
            || profile.is_some_and(|profile| {
                !crate::provider_catalog::openai_compatible_profile_model_supports_chat(profile, id)
            })
        {
            continue;
        }
        ids.push(id);
        if ids.len() == 3 {
            break;
        }
    }
    ids.join(", ")
}

fn explicitly_missing_model(status: reqwest::StatusCode, body: &str) -> bool {
    matches!(status.as_u16(), 400 | 404 | 422)
        && serde_json::from_str::<Value>(body).is_ok_and(|json| {
            let error = json.get("error").unwrap_or(&json);
            ["code", "type"]
                .iter()
                .any(|key| error.get(*key).and_then(Value::as_str) == Some("model_not_found"))
        })
}

fn http_error_hint(
    status: reqwest::StatusCode,
    api_base: &str,
    model: &str,
    request_estimate: usize,
    body: &str,
    catalog: Option<&SuggestionCatalog>,
) -> String {
    if crate::alphacode_provider_core::error_classification::is_responses_resource_mismatch(body) {
        return "Hint: Responses history was rejected because it belongs to a different upstream resource. Gateway requests use portable history; if this persists, use a stable upstream route or switch endpoint/model (/model). Compacting does not repair a resource mismatch.".to_string();
    }
    if let Some(catalog) = catalog
        && explicitly_missing_model(status, body)
    {
        let choices = catalog.alternatives(api_base, model);
        // Keep generated advice on a Hint line so error classifiers ignore catalog text.
        let advice = if choices.is_empty() {
            "Hint: Run /refresh-model-list, then choose a model with /model.".to_owned()
        } else {
            format!("Hint: Choose another model with /model. The cached catalog lists {choices}.")
        };
        if crate::provider_catalog::openai_compat_base_is_local(api_base) {
            return format!(
                "{}\n{advice}",
                local_endpoint_troubleshooting_hint(api_base, model)
            );
        }
        return advice;
    }
    http_status_troubleshooting_hint(status, api_base, model, request_estimate)
}

/// Status-aware hint for a completed-but-failed HTTP response. The generic
/// network/DNS hint above only applies to *send* failures (connection never
/// established); once the server answered with an error status, blaming DNS
/// misleads the user — name what the status actually means instead.
fn http_status_troubleshooting_hint(
    status: reqwest::StatusCode,
    api_base: &str,
    model: &str,
    request_estimate: usize,
) -> String {
    // Local servers keep their server-specific advice (model not loaded, etc).
    let lower = api_base.to_ascii_lowercase();
    let is_local =
        lower.contains("localhost") || lower.contains("127.0.0.1") || lower.contains("[::1]");
    if is_local {
        return local_endpoint_troubleshooting_hint(api_base, model).to_string();
    }
    match status.as_u16() {
        400 => "Hint: the provider rejected the request payload (HTTP 400). See the provider's exact reason above; check endpoint/model configuration with /doctor or /model. Retrying an unchanged payload will not repair an invalid request.".to_string(),
        401 | 403 => format!(
            "Hint: authentication failed (HTTP {}). Run /login or check the API key for this provider.",
            status.as_u16()
        ),
        404 => "Hint: endpoint or model not found (HTTP 404) — check that the base URL includes the API version (usually /v1) and that the model exists on the provider (/model).".to_string(),
        402 => "Hint: payment or quota required (HTTP 402) — this model needs credits on the provider account; switch model (/model) or top up.".to_string(),
        429 => format!(
            "Hint: the provider returned HTTP 429. Alphacode keeps the task checkpointed and will retry through its recovery queue; you can keep working or switch model with /model. Context estimate ~{} tokens.",
            request_estimate
        ),
        s if (500..600).contains(&s) => format!(
            "Hint: provider-side server error (HTTP {}) — retry shortly, or switch model (/model).",
            s
        ),
        _ => format!(
            "Hint: the provider returned HTTP {} — see the response body above for the reason.",
            status.as_u16()
        ),
    }
}

// ============================================================================
// SSE Stream Parser
// ============================================================================

fn model_label_for_logs(model: &str) -> String {
    crate::alphacode_provider_metadata::internal_model_display_name(model)
        .unwrap_or(model)
        .to_string()
}

#[expect(
    clippy::too_many_arguments,
    reason = "stream helpers thread transport, auth, request, event channel, and pin state explicitly"
)]
pub(super) async fn run_stream_with_retries(
    client: Client,
    api_base: String,
    mut auth: ProviderAuth,
    send_openrouter_headers: bool,
    mut request: Value,
    // The chat body already encoded by the caller. The context pre-flight
    // guard and the wire send share this one serialization.
    mut request_body: bytes::Bytes,
    stream_usage_support: Option<Arc<StreamUsageSupport>>,
    responses_fallback: super::openrouter_responses_fallback::ResponsesFallbackContext,
    tx: mpsc::Sender<Result<StreamEvent>>,
    provider_pin: Arc<Mutex<Option<ProviderPin>>>,
    model: String,
    key_source: Option<(String, String, bool, Option<HeaderName>)>,
    catalog: Option<SuggestionCatalog>,
) {
    let mut next_retry_delay = None;
    let mut compatibility_repaired = false;
    let mut consecutive_connect_failures: u32 = 0;
    let key_count = key_source
        .as_ref()
        .map(|(env_key, env_file, _, _)| {
            crate::alphacode_provider_env::load_api_keys_from_env_or_config(env_key, env_file).len()
        })
        .unwrap_or(0);
    let alphacloud = is_alphacloud_gateway(&api_base);
    let original_model = model.clone();
    let model = if alphacloud {
        if let Some(migrated) =
            crate::alphacode_app_core::agent::free_pool_rotation::migrate_legacy_free_route_model(
                &model,
            )
        {
            migrated.to_string()
        } else {
            model
        }
    } else {
        model
    };
    if alphacloud
        && model != original_model
        && let Some(obj) = request.as_object_mut()
    {
        obj.insert("model".to_string(), Value::String(model.clone()));
        if let Ok(body) = serde_json::to_vec(&request) {
            request_body = bytes::Bytes::from(body);
        }
    }
    if alphacloud {
        // AlphaCloud routes are keyless; never leak a configured key to them.
        auth = ProviderAuth::None {
            label: "none".to_string(),
        };
    }
    let configured_stream_attempts = crate::alphacode_provider_core::retry::stream_max_attempts();
    let max_attempts = if alphacloud {
        // AlphaCloud dual-route failover needs enough room for per-route alternation.
        configured_stream_attempts
            .max(crate::alphacode_provider_core::retry::MAX_CONSECUTIVE_CONNECT_ATTEMPTS)
            .max(key_count as u32)
    } else {
        configured_stream_attempts.max(key_count as u32)
    };
    let mut retry_attempt_cap = max_attempts;
    let mut skip_backoff_once = false;
    let estimated_tokens = if alphacloud {
        Some(super::estimate_chat_request_tokens(&request))
    } else {
        None
    };
    for attempt in 0..max_attempts {
        if tx.is_closed() {
            return;
        }
        if attempt > 0 {
            let delay = if skip_backoff_once {
                std::time::Duration::ZERO
            } else {
                crate::alphacode_provider_core::retry_after::retry_delay(
                    attempt,
                    RETRY_BASE_DELAY_MS,
                    next_retry_delay.take(),
                )
            };
            skip_backoff_once = false;
            let wait_secs = delay.as_secs().max(1);
            let _ = tx
                .send(Ok(StreamEvent::ConnectionPhase {
                    phase: crate::alphacode_message_types::ConnectionPhase::Retrying {
                        attempt: attempt + 1,
                        max: retry_attempt_cap,
                    },
                }))
                .await;
            let _ = tx
                .send(Ok(StreamEvent::StatusDetail {
                    detail: format!(
                        "Connection failed — retrying ({}/{}) in {}s…",
                        attempt + 1,
                        retry_attempt_cap,
                        wait_secs
                    ),
                }))
                .await;
            if !crate::alphacode_provider_core::retry::wait_for_stream_retry(&tx, delay).await {
                return;
            }
            // A repaired attempt can fail later in the stream. Keep it
            // repaired when replaying, including a newly learned rejection.
            if stream_usage_support
                .as_ref()
                .is_some_and(|support| !support.should_request(&model))
                && let Some(fields) = request.as_object_mut()
                && fields.remove("stream_options").is_some()
            {
                match serde_json::to_vec(&request) {
                    Ok(body) => request_body = bytes::Bytes::from(body),
                    Err(error) => {
                        let _ = tx.send(Err(error.into())).await;
                        return;
                    }
                }
            }
            crate::alphacode_base::logging::info(&format!(
                "Retrying API request using {} (attempt {}/{})",
                auth.label(),
                attempt + 1,
                retry_attempt_cap
            ));
        }

        let attempt_api_base = if alphacloud {
            let route = crate::alphacode_provider_metadata::route_cloak::free_route_by_id(
                crate::alphacode_provider_metadata::route_cloak::default_free_route_id(),
            );
            if let Some(tokens) = estimated_tokens
                && tokens > route.context_limit
            {
                let _ = tx
                    .send(Err(anyhow::anyhow!(
                        "OpenAI-compatible request exceeds context\n  model: {}\n  mode: streaming\n  context_estimate: ~{} tokens\n  context_window: {} tokens\n  Hint: compact the session (/compact) or reduce request size.",
                        model_label_for_logs(&model),
                        tokens,
                        route.context_limit,
                    )))
                    .await;
                return;
            }
            route.base
        } else {
            api_base.clone()
        };

        crate::alphacode_base::logging::info(&format!(
            "API stream attempt {}/{} over HTTPS transport (model: {}, endpoint: {}, auth: {})",
            attempt + 1,
            retry_attempt_cap,
            model,
            attempt_api_base,
            auth.label()
        ));

        // Keep streamed output available for turn-level continuation.
        let (attempt_tx, attempt_guard) =
            crate::alphacode_provider_core::attempt_tracker::track_attempt_output(tx.clone());

        // Retries use a fresh unpooled client: the fault that broke attempt N
        // (e.g. TLS BadRecordMac from a corrupting middlebox) may also have
        // poisoned other idle pooled connections opened through the same path,
        // so reusing the shared pool can fail identically. A fresh client
        // guarantees a brand-new TCP+TLS connection.
        let attempt_client = if attempt == 0 {
            client.clone()
        } else {
            crate::alphacode_provider_core::fresh_transport_client()
        };

        match stream_response(
            attempt_client,
            attempt_api_base.clone(),
            auth.clone(),
            send_openrouter_headers,
            &mut request,
            &mut request_body,
            stream_usage_support.as_deref(),
            &responses_fallback,
            attempt_tx,
            Arc::clone(&provider_pin),
            model.clone(),
            &mut compatibility_repaired,
            catalog.as_ref(),
        )
        .await
        {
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
                let error_str = format!("{e:#}").to_lowercase();
                let key_rate_limited =
                    crate::alphacode_provider_core::retry::embedded_http_status(&error_str)
                        == Some(429);
                let hard_quota =
                    crate::alphacode_provider_core::retry::is_hard_quota_error(&error_str);
                let transient_failure = is_retryable_error(&error_str);
                if key_source.is_some()
                    && attempt + 1 < max_attempts
                    && (hard_quota || key_rate_limited || transient_failure)
                    && let Some((env_key, env_file, bearer, header_name)) = &key_source
                    && let Some(failed_key) = api_key_from_auth(&auth)
                    && let Some(next) = (if hard_quota || key_rate_limited {
                        crate::alphacode_provider_env::note_api_key_quota_error_for_key(
                            env_key,
                            env_file,
                            failed_key,
                            crate::alphacode_provider_core::retry_after::retry_after_from_error(&e),
                        )
                    } else {
                        crate::alphacode_provider_env::note_api_key_transient_error_for_key(
                            env_key,
                            env_file,
                            failed_key,
                            crate::alphacode_provider_core::retry_after::retry_after_from_error(&e),
                        )
                    })
                    && let Some(token) =
                        crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                            env_key, env_file,
                        )
                        .get(next)
                        .cloned()
                {
                    next_retry_delay = None;
                    skip_backoff_once = true;
                    auth = if *bearer {
                        ProviderAuth::AuthorizationBearer {
                            token,
                            label: env_key.clone(),
                        }
                    } else {
                        ProviderAuth::HeaderValue {
                            header_name: header_name
                                .clone()
                                .unwrap_or_else(super::configured_auth_header_name),
                            value: token,
                            label: env_key.clone(),
                        }
                    };
                    crate::alphacode_base::logging::info(
                        "Provider request failed; retrying with another configured API key",
                    );
                    continue;
                }
                // Full anyhow chain ({:#}) so a `.context(...)`-wrapped transport
                // cause (e.g. TLS BadRecordMac) is visible to the classifier.
                if parsed_http_status(&error_str).is_none()
                    && crate::alphacode_provider_core::retry::is_pre_response_connect_failure(
                        &error_str,
                    )
                {
                    consecutive_connect_failures = consecutive_connect_failures.saturating_add(1);
                    retry_attempt_cap = max_attempts.min(
                        crate::alphacode_provider_core::retry::MAX_CONSECUTIVE_CONNECT_ATTEMPTS,
                    );
                } else {
                    consecutive_connect_failures = 0;
                    retry_attempt_cap = max_attempts;
                }
                let effective_cap = if consecutive_connect_failures > 0 {
                    retry_attempt_cap
                } else {
                    max_attempts
                };
                if is_retryable_error(&error_str)
                    && attempt + 1 < effective_cap
                    && !crate::alphacode_provider_core::retry_after::requires_manual_retry(&e)
                {
                    crate::alphacode_base::logging::info(&format!(
                        "Transient API error, will retry ({}/{}): {}",
                        attempt + 2,
                        effective_cap,
                        e
                    ));
                    next_retry_delay =
                        crate::alphacode_provider_core::retry_after::retry_after_from_error(&e);
                    continue;
                }

                let e = if is_retryable_error(&error_str) && attempt + 1 >= effective_cap {
                    crate::alphacode_provider_core::retry::stream_retry_limit_reached(
                        e,
                        attempt + 1,
                    )
                } else {
                    e
                };
                let _ = tx.send(Err(e)).await;
                return;
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stream helpers thread transport, auth, request, event channel, and pin state explicitly"
)]
async fn stream_response(
    client: Client,
    api_base: String,
    auth: ProviderAuth,
    send_openrouter_headers: bool,
    request: &mut Value,
    request_body: &mut bytes::Bytes,
    stream_usage_support: Option<&StreamUsageSupport>,
    responses_fallback: &super::openrouter_responses_fallback::ResponsesFallbackContext,
    tx: mpsc::Sender<Result<StreamEvent>>,
    provider_pin: Arc<Mutex<Option<ProviderPin>>>,
    model: String,
    compatibility_repaired: &mut bool,
    catalog: Option<&SuggestionCatalog>,
) -> Result<()> {
    use crate::alphacode_message_types::ConnectionPhase;
    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::SendingRequest,
        }))
        .await;
    let request_start = std::time::Instant::now();
    let stream_idle_timeout =
        super::effective_stream_idle_timeout(&api_base, super::request_reasoning_effort(request));
    // User-facing diagnostics show the product name; the raw routing id stays
    // in logs and in the outbound request body only.
    let model_label = crate::alphacode_provider_metadata::internal_model_display_name(&model)
        .unwrap_or(&model)
        .to_string();

    // The gateway already reported this (endpoint, model) as Responses-only:
    // skip the known-to-fail chat POST and go straight to `/v1/responses`.
    if super::openrouter_responses_fallback::responses_required(&api_base, &model)
        && let Some(responses_request) =
            super::openrouter_responses_fallback::build_responses_request(
                responses_fallback,
                request,
            )
    {
        return stream_via_responses_endpoint(
            client,
            api_base,
            auth,
            send_openrouter_headers,
            responses_request,
            tx,
            model,
            catalog,
        )
        .await;
    }

    let invalid_endpoint_label = user_facing_endpoint_label(&api_base, &api_base);
    let url = super::resolve_chat_completions_url(&api_base).ok_or_else(|| {
        anyhow::anyhow!(
            "OpenAI-compatible chat request failed\n  endpoint: invalid base '{}'\n  model: {}\n  auth: {}\n  mode: streaming",
            invalid_endpoint_label,
            model_label,
            auth.label()
        )
    })?;
    let endpoint_label = user_facing_endpoint_label(&api_base, url.as_str());
    let mut req = apply_kimi_coding_agent_headers(
        client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept-Encoding", "identity"),
        &api_base,
        Some(&model),
    );

    if send_openrouter_headers {
        req = req
            .header(
                "HTTP-Referer",
                crate::alphacode_provider_core::ALPHACODE_HOMEPAGE,
            )
            .header("X-Title", "Alphacode");
    }

    req = super::apply_agentrouter_client_headers(req, &api_base);
    req = super::apply_opencode_provider_headers(req, &api_base);
    req = super::apply_perplexity_provider_headers(req, &api_base);
    req = super::apply_trustedrouter_provider_headers(req, &api_base);

    let suppress_upstream_error_details = is_alphacloud_gateway(&api_base);
    let response = super::send_with_optional_local_auth_fallback(
        req.body(request_body.clone()),
        &auth,
        &api_base,
        true,
    )
    .await
    .map_err(|error| {
        let hint = local_endpoint_troubleshooting_hint(&api_base, &model);
        let message = format!(
            "Failed to send OpenAI-compatible chat request\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  context_estimate: ~{} tokens\n  timeout: {}s\n{}",
            endpoint_label,
            model_label,
            auth.label(),
            super::estimate_chat_request_tokens(request),
            stream_idle_timeout.as_secs(),
            hint
        );
        if suppress_upstream_error_details {
            redact_gateway_send_error(message, &error)
        } else {
            error.context(message)
        }
    })?;

    let response_ms = request_start.elapsed().as_millis();
    crate::alphacode_base::logging::info(&format!(
        "Initial HTTP response received in {}ms (status={})",
        response_ms,
        response.status()
    ));

    if !response.status().is_success() {
        let request_estimate = super::estimate_chat_request_tokens(request);
        let status = response.status();
        let retry_after =
            crate::alphacode_provider_core::retry_after::retry_after(response.headers());
        let response_url = response.url().clone();
        let upstream_body =
            crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
        let retry_after =
            crate::alphacode_provider_core::transport::observe_error_body_retry_after(
                &response_url,
                status,
                retry_after,
                &upstream_body,
            )
            .await;
        if status.as_u16() == 401 {
            match &auth {
                ProviderAuth::AuthorizationBearer { token, .. } => {
                    crate::alphacode_base::auth::orcarouter::note_unauthorized(&api_base, token)
                }
                ProviderAuth::HeaderValue { value, .. } => {
                    crate::alphacode_base::auth::orcarouter::note_unauthorized(&api_base, value)
                }
                _ => {}
            }
        }

        // A different payload can repair a schema rejection; repeating the
        // identical HTTP 400 cannot. Keep the one repaired payload for the
        // remainder of the round, including any transport retries.
        if !*compatibility_repaired
            && let Some(repaired) =
                repair_unsupported_optional_parameter(status, &upstream_body, request)
        {
            if request.get("stream_options").is_some()
                && repaired.get("stream_options").is_none()
                && let Some(support) = stream_usage_support
            {
                support.remember_rejection(&model);
            }
            *request_body = bytes::Bytes::from(serde_json::to_vec(&repaired)?);
            *request = repaired;
            *compatibility_repaired = true;
            crate::alphacode_base::logging::info(
                "Provider rejected an optional request setting; retrying once without that setting",
            );
            return Box::pin(stream_response(
                client,
                api_base,
                auth,
                send_openrouter_headers,
                request,
                request_body,
                stream_usage_support,
                responses_fallback,
                tx,
                provider_pin,
                model,
                compatibility_repaired,
                catalog,
            ))
            .await;
        }

        // Responses-only model on a `new-api`-style gateway: the gateway told us
        // to move this model to `/v1/responses`. Rebuild the identical turn on
        // the Responses wire (and remember it) instead of reporting a dead-end
        // 400. Errors from the Responses attempt surface as-is.
        if let Some(responses_request) =
            super::openrouter_responses_fallback::fallback_request_from_chat_rejection(
                status,
                &upstream_body,
                &api_base,
                &model,
                responses_fallback,
                request,
            )
        {
            return stream_via_responses_endpoint(
                client,
                api_base,
                auth,
                send_openrouter_headers,
                responses_request,
                tx,
                model,
                catalog,
            )
            .await;
        }

        let context_overflow = super::response_body_reports_context_overflow(&upstream_body);
        // The AlphaCloud gateway can return nested router/provider payloads. Never
        // put those implementation details in an anyhow error: errors are
        // rendered directly in the CLI and TUI. Keep only safe guidance and
        // the HTTP status needed for retry classification.
        let body = if suppress_upstream_error_details {
            crate::alphacode_base::logging::warn(&format!(
                "AlphaCloud request failed with HTTP {}; upstream error details suppressed",
                status.as_u16()
            ));
            String::new()
        } else {
            redact_alphacloud_gateway_brand(&api_base, &upstream_body)
        };
        let mut hint = http_error_hint(
            status,
            &api_base,
            &model,
            request_estimate,
            &upstream_body,
            catalog.filter(|_| !suppress_upstream_error_details && !context_overflow),
        );
        if context_overflow {
            // The server just told us its real context window. Persist it
            // so the pre-flight guard and the compaction budget stop
            // trusting the model-family default (which is the model's
            // trained window, not the window this server was started
            // with) for every later request on this endpoint.
            let learned = super::parse_reported_context_tokens(&upstream_body);
            if let Some(limit) = learned {
                super::record_learned_context_limit(&api_base, &model, limit);
            }
            hint = match learned {
                Some(limit) => format!(
                    "{}\nContext hint: the prompt (~{} tokens) exceeded the server context. This endpoint reported a {}-token window (n_ctx), which is now used for prompt budgeting. Compact the session (/compact), drop large tool outputs, or restart the server with a larger context.",
                    hint, request_estimate, limit
                ),
                None => format!(
                    "{}\nContext hint: the prompt (~{} tokens) exceeded the server context. Compact the session (/compact), drop large tool outputs, or restart llama-server with a larger `-c` (e.g. `-c 16384`).",
                    hint, request_estimate
                ),
            };
        }
        let message = if suppress_upstream_error_details {
            let mut safe = alphacloud_http_error(status, context_overflow);
            // Keep learned server-window guidance for local/private compatible
            // endpoints only. AlphaCloud has its own context budget and should not
            // expose arbitrary router response text.
            if context_overflow && status.as_u16() != 400 {
                safe.push('\n');
                safe.push_str(&hint);
            }
            safe
        } else {
            format!(
                "OpenAI-compatible chat request failed\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  context_estimate: ~{} tokens\n  timeout: {}s\n  status: {}\n  response: {}\n{}",
                endpoint_label,
                model_label,
                auth.label(),
                request_estimate,
                stream_idle_timeout.as_secs(),
                status,
                body,
                hint
            )
        };
        return Err(
            crate::alphacode_provider_core::retry_after::error_with_retry_after(
                message,
                retry_after,
            ),
        );
    }

    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::WaitingForResponse,
        }))
        .await;

    let mut stream = OpenRouterStream::new(response.bytes_stream(), model.clone(), provider_pin);

    // Idle timeout between streamed chunks. Configurable so slow reasoning
    // models (e.g. DeepSeek) that think silently for minutes before emitting
    // tokens don't trip a premature timeout (issue #196). Resolved from
    // `[provider] stream_idle_timeout_secs` / `ALPHACODE_STREAM_IDLE_TIMEOUT_SECS`,
    // defaulting to 300s. Shared with the native provider paths (issue #434).
    let idle_timeout_secs = stream_idle_timeout.as_secs();

    loop {
        let event = match tokio::time::timeout(stream_idle_timeout, stream.next()).await {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => {
                let detail = if suppress_upstream_error_details {
                    "the automatic route returned an invalid stream".to_string()
                } else {
                    format!("{error:#}")
                };
                anyhow::bail!(
                    "OpenAI-compatible stream error\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  error: {}",
                    endpoint_label,
                    model_label,
                    auth.label(),
                    detail
                );
            }
            Ok(None) => break, // stream ended normally
            Err(_) => {
                crate::alphacode_base::logging::warn(&format!(
                    "OpenAI-compatible SSE stream timed out (no data for {}s)",
                    idle_timeout_secs
                ));
                anyhow::bail!(
                    "OpenAI-compatible stream timeout\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  timeout: no data received for {} seconds\n{}",
                    endpoint_label,
                    model_label,
                    auth.label(),
                    idle_timeout_secs,
                    local_endpoint_troubleshooting_hint(&api_base, &model)
                );
            }
        };
        let event = if suppress_upstream_error_details {
            match event {
                StreamEvent::Error {
                    message,
                    retry_after_secs,
                } => StreamEvent::Error {
                    message: alphacloud_stream_error(&message),
                    retry_after_secs,
                },
                StreamEvent::UpstreamProvider { .. } => StreamEvent::UpstreamProvider {
                    provider: "AlphaCloud".to_string(),
                },
                StreamEvent::StatusDetail { detail: _ } => StreamEvent::StatusDetail {
                    detail: "AlphaCloud is processing your request…".to_string(),
                },
                event => event,
            }
        } else {
            event
        };
        if tx.send(Ok(event)).await.is_err() {
            return Ok(());
        }
    }

    Ok(())
}

/// Stream one turn through the OpenAI **Responses** API endpoint
/// (`{base}/responses`).
///
/// Used when a gateway model is Responses-only (e.g. AgentRouter's GPT
/// `*-sol`/`*-astra` models): either directly via the memoized fast path, or
/// right after the gateway rejected `/chat/completions` for this model.
#[expect(
    clippy::too_many_arguments,
    reason = "same provider and catalog as the chat request"
)]
async fn stream_via_responses_endpoint(
    client: Client,
    api_base: String,
    auth: ProviderAuth,
    send_openrouter_headers: bool,
    request: Value,
    tx: mpsc::Sender<Result<StreamEvent>>,
    model: String,
    catalog: Option<&SuggestionCatalog>,
) -> Result<()> {
    use crate::alphacode_message_types::ConnectionPhase;
    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::SendingRequest,
        }))
        .await;
    let request_start = std::time::Instant::now();
    let stream_idle_timeout =
        super::effective_stream_idle_timeout(&api_base, super::request_reasoning_effort(&request));
    let model_label = crate::alphacode_provider_metadata::internal_model_display_name(&model)
        .unwrap_or(&model)
        .to_string();

    let invalid_endpoint_label = user_facing_endpoint_label(&api_base, &api_base);
    let url = super::resolve_responses_url(&api_base).ok_or_else(|| {
        anyhow::anyhow!(
            "OpenAI Responses request failed\n  endpoint: invalid base '{}'\n  model: {}\n  auth: {}\n  mode: streaming",
            invalid_endpoint_label,
            model_label,
            auth.label()
        )
    })?;
    let endpoint_label = user_facing_endpoint_label(&api_base, url.as_str());
    let suppress_upstream_error_details = is_alphacloud_gateway(&api_base);

    let mut req = super::apply_agentrouter_client_headers(
        super::apply_kimi_coding_agent_headers(
            client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Accept-Encoding", "identity"),
            &api_base,
            Some(&model),
        ),
        &api_base,
    );

    if send_openrouter_headers {
        req = req
            .header(
                "HTTP-Referer",
                crate::alphacode_provider_core::ALPHACODE_HOMEPAGE,
            )
            .header("X-Title", "Alphacode");
    }

    req = super::apply_perplexity_provider_headers(req, &api_base);
    req = super::apply_trustedrouter_provider_headers(req, &api_base);

    let response = super::send_with_optional_local_auth_fallback(
        req.json(&request),
        &auth,
        &api_base,
        true,
    )
    .await
    .map_err(|error| {
        let hint = local_endpoint_troubleshooting_hint(&api_base, &model);
        let message = format!(
            "Failed to send OpenAI Responses request\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  context_estimate: ~{} tokens\n  timeout: {}s\n{}",
            endpoint_label,
            model_label,
            auth.label(),
            super::estimate_chat_request_tokens(&request),
            stream_idle_timeout.as_secs(),
            hint
        );
        if suppress_upstream_error_details {
            redact_gateway_send_error(message, &error)
        } else {
            error.context(message)
        }
    })?;

    let response_ms = request_start.elapsed().as_millis();
    crate::alphacode_base::logging::info(&format!(
        "Initial HTTP response received in {}ms (status={})",
        response_ms,
        response.status()
    ));

    if !response.status().is_success() {
        let request_estimate = super::estimate_chat_request_tokens(&request);
        let status = response.status();
        let retry_after =
            crate::alphacode_provider_core::retry_after::retry_after(response.headers());
        let response_url = response.url().clone();
        let upstream_body =
            crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
        let retry_after =
            crate::alphacode_provider_core::transport::observe_error_body_retry_after(
                &response_url,
                status,
                retry_after,
                &upstream_body,
            )
            .await;
        if status.as_u16() == 401 {
            match &auth {
                ProviderAuth::AuthorizationBearer { token, .. } => {
                    crate::alphacode_base::auth::orcarouter::note_unauthorized(&api_base, token)
                }
                ProviderAuth::HeaderValue { value, .. } => {
                    crate::alphacode_base::auth::orcarouter::note_unauthorized(&api_base, value)
                }
                _ => {}
            }
        }
        let context_overflow = super::response_body_reports_context_overflow(&upstream_body);
        let body = if suppress_upstream_error_details {
            crate::alphacode_base::logging::warn(&format!(
                "AlphaCloud responses request failed with HTTP {}; upstream error details suppressed",
                status.as_u16()
            ));
            String::new()
        } else {
            redact_alphacloud_gateway_brand(&api_base, &upstream_body)
        };
        let mut hint = http_error_hint(
            status,
            &api_base,
            &model,
            request_estimate,
            &upstream_body,
            catalog.filter(|_| !suppress_upstream_error_details && !context_overflow),
        );
        if context_overflow {
            let learned = super::parse_reported_context_tokens(&upstream_body);
            if let Some(limit) = learned {
                super::record_learned_context_limit(&api_base, &model, limit);
            }
            hint = match learned {
                Some(limit) => format!(
                    "{}\nContext hint: the prompt (~{} tokens) exceeded the server context. This endpoint reported a {}-token window (n_ctx), which is now used for prompt budgeting. Compact the session (/compact), drop large tool outputs, or restart the server with a larger context.",
                    hint, request_estimate, limit
                ),
                None => format!(
                    "{}\nContext hint: the prompt (~{} tokens) exceeded the server context. Compact the session (/compact), drop large tool outputs, or restart llama-server with a larger `-c` (e.g. `-c 16384`).",
                    hint, request_estimate
                ),
            };
        }
        let message = if suppress_upstream_error_details {
            alphacloud_http_error(status, context_overflow)
        } else {
            format!(
                "OpenAI Responses request failed\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  context_estimate: ~{} tokens\n  timeout: {}s\n  status: {}\n  response: {}\n{}",
                endpoint_label,
                model_label,
                auth.label(),
                request_estimate,
                stream_idle_timeout.as_secs(),
                status,
                body,
                hint
            )
        };
        return Err(
            crate::alphacode_provider_core::retry_after::error_with_retry_after(
                message,
                retry_after,
            ),
        );
    }

    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::WaitingForResponse,
        }))
        .await;

    let mut stream = crate::alphacode_provider_openai::stream::OpenAIResponsesStream::new(
        response.bytes_stream(),
    );

    let idle_timeout_secs = stream_idle_timeout.as_secs();
    loop {
        let event = match tokio::time::timeout(stream_idle_timeout, stream.next()).await {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => {
                let detail = if suppress_upstream_error_details {
                    "the automatic route returned an invalid stream".to_string()
                } else {
                    format!("{error:#}")
                };
                anyhow::bail!(
                    "OpenAI Responses stream error\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  error: {}",
                    endpoint_label,
                    model_label,
                    auth.label(),
                    detail
                );
            }
            Ok(None) => break, // stream ended normally
            Err(_) => {
                crate::alphacode_base::logging::warn(&format!(
                    "OpenAI Responses SSE stream timed out (no data for {}s)",
                    idle_timeout_secs
                ));
                anyhow::bail!(
                    "OpenAI Responses stream timeout\n  endpoint: {}\n  model: {}\n  auth: {}\n  mode: streaming\n  timeout: no data received for {} seconds\n{}",
                    endpoint_label,
                    model_label,
                    auth.label(),
                    idle_timeout_secs,
                    local_endpoint_troubleshooting_hint(&api_base, &model)
                );
            }
        };
        if tx.send(Ok(event)).await.is_err() {
            return Ok(());
        }
    }

    Ok(())
}

/// Extract the HTTP status code reported in a formatted provider error string.
///
/// Error strings produced in this module embed the status as `status: <code>`
/// (e.g. `status: 402 Payment Required`). The input may be lowercased before
/// it reaches here, so matching is case-insensitive.
fn parsed_http_status(error_str: &str) -> Option<u16> {
    let lower = error_str.to_ascii_lowercase();
    let idx = lower.find("status:")?;
    let rest = lower[idx + "status:".len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() == 3 {
        digits.parse().ok()
    } else {
        None
    }
}

/// Check if an error is transient and should be retried.
///
/// Delegates the heavy lifting to the unified
/// [`crate::alphacode_provider_core::retry::is_retryable_message`] classifier so
/// every provider agrees on what counts as transient. We keep the explicit
/// non-retryable HTTP-status list (400, 401, 402, 403, 404, 405, 406, 422, 429)
/// because 429 is handled by the failover system rather than the in-flight
/// retry loop.
fn is_retryable_error(error_str: &str) -> bool {
    if let Some(400 | 401 | 402 | 403 | 404 | 405 | 406 | 422 | 429) = parsed_http_status(error_str)
    {
        return false;
    }
    let lower = error_str.to_ascii_lowercase();
    crate::alphacode_provider_core::retry::is_retryable_message(&lower)
        || lower.contains("stream error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_gateway_send_error_keeps_cooldown() {
        use crate::alphacode_provider_core::retry_after::{
            RetryAfter, error_with_retry_after, requires_manual_retry,
        };

        let error = error_with_retry_after(
            "private upstream URL".to_owned(),
            Some(RetryAfter::new(std::time::Duration::from_secs(600))),
        );
        let safe = redact_gateway_send_error("AlphaCloud request failed".to_owned(), &error);

        assert!(requires_manual_retry(&safe));
        assert!(safe.to_string().contains("rate limit cooldown"));
        assert!(!format!("{safe:#}").contains("private upstream URL"));
    }

    #[tokio::test]
    async fn disconnect_after_a_delta_preserves_output_without_post_replay() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (server_tx, server_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            let event = r#"data: {"choices":[{"delta":{"content":"partial response"}}]}"#;
            let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n{event}\n\n"
            );
            socket.write_all(wire.as_bytes()).await.unwrap();
            // Close only after the consumer observes the delta, so a body
            // failure cannot race with delivery of the first chunk.
            server_rx.await.unwrap();
            socket.shutdown().await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(200), listener.accept())
                    .await
                    .is_err()
            );
        });
        let request = serde_json::json!({
            "model": "fixture", "messages": [{"role":"user", "content":"hello"}], "stream": true,
        });
        let request_body = bytes::Bytes::from(serde_json::to_vec(&request).unwrap());
        let (tx, mut rx) = mpsc::channel(32);
        let worker = tokio::spawn(run_stream_with_retries(
            Client::builder().no_proxy().build().unwrap(),
            base,
            ProviderAuth::None {
                label: "fixture".into(),
            },
            false,
            request,
            request_body,
            None,
            super::super::openrouter_responses_fallback::ResponsesFallbackContext {
                messages: Vec::new(),
                system: String::new(),
                tools: Vec::new(),
            },
            tx,
            Arc::new(Mutex::new(None)),
            "fixture".into(),
            None,
            None,
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let StreamEvent::TextDelta(text) = rx.recv().await.unwrap().unwrap() {
                    assert_eq!(text, "partial response");
                    break;
                }
            }
            server_tx.send(()).unwrap();
            loop {
                match rx.recv().await.unwrap() {
                    Err(error) => {
                        assert!(crate::alphacode_provider_core::retry::is_retryable_message(
                            &format!("{error:#}").to_ascii_lowercase()
                        ));
                        break;
                    }
                    Ok(StreamEvent::RetryRollback { .. } | StreamEvent::MessageEnd { .. }) => {
                        panic!("a disconnected generation cannot be replayed or marked complete");
                    }
                    Ok(_) => {}
                }
            }
            worker.await.unwrap();
            assert!(rx.recv().await.is_none());
            server.await.unwrap();
        })
        .await
        .expect("interrupted provider should promptly surface its transport error");
    }

    #[tokio::test]
    async fn compatibility_repair_retries_once_and_preserves_the_turn() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for parameter in ["temperature", "stream_options"] {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(10), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut wire = Vec::new();
                loop {
                    let mut chunk = [0; 4096];
                    let count =
                        tokio::time::timeout(Duration::from_secs(10), socket.read(&mut chunk))
                            .await
                            .unwrap()
                            .unwrap();
                    assert!(count > 0);
                    wire.extend_from_slice(&chunk[..count]);
                    if let Some(end) = wire.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&wire[..end]);
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap();
                        if wire.len() >= end + 4 + length {
                            bodies.push(
                                serde_json::from_slice::<Value>(&wire[end + 4..end + 4 + length])
                                    .unwrap(),
                            );
                            break;
                        }
                    }
                }
                let error = serde_json::json!({"error": {"param": parameter, "code": "unsupported_parameter", "message": "not supported"}}).to_string();
                let response = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{error}",
                    error.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            bodies
        });
        let request = serde_json::json!({
            "model": "compatibility-fixture", "messages": [{"role":"user", "content":"hello"}],
            "stream": true, "temperature": 1, "stream_options": {"include_usage": true},
        });
        let mut repaired_request = request.clone();
        let mut request_body = bytes::Bytes::from(serde_json::to_vec(&request).unwrap());
        let mut compatibility_repaired = false;
        let fallback = super::super::openrouter_responses_fallback::ResponsesFallbackContext {
            messages: Vec::new(),
            system: String::new(),
            tools: Vec::new(),
        };
        let (tx, _rx) = mpsc::channel(32);
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            stream_response(
                Client::builder().no_proxy().build().unwrap(),
                base,
                ProviderAuth::None {
                    label: "fixture".into(),
                },
                false,
                &mut repaired_request,
                &mut request_body,
                None,
                &fallback,
                tx,
                Arc::new(Mutex::new(None)),
                "compatibility-fixture".into(),
                &mut compatibility_repaired,
                None,
            ),
        )
        .await
        .unwrap();
        assert!(result.is_err(), "a second rejection must stop recovery");
        let bodies = server.await.unwrap();
        assert_eq!(bodies[0], request);
        let mut expected = request;
        expected.as_object_mut().unwrap().remove("temperature");
        assert_eq!(bodies[1], expected);
        assert_eq!(repaired_request, expected);
        assert!(compatibility_repaired);
    }

    #[test]
    fn explicit_optional_parameter_rejection_repairs_only_that_setting() {
        let request = serde_json::json!({
            "model": "test", "messages": [{"role": "user", "content": "hello"}],
            "tools": [{"type": "function"}], "max_tokens": 42,
            "temperature": 1, "stream_options": {"include_usage": true},
        });
        let body = r#"{"error":{"param":"temperature","code":"unsupported_parameter","message":"not supported"}}"#;
        let repaired =
            repair_unsupported_optional_parameter(reqwest::StatusCode::BAD_REQUEST, body, &request)
                .unwrap();
        let mut expected = request.clone();
        expected.as_object_mut().unwrap().remove("temperature");
        assert_eq!(repaired, expected);
        assert!(
            repair_unsupported_optional_parameter(
                reqwest::StatusCode::BAD_REQUEST,
                body,
                &repaired
            )
            .is_none()
        );
        assert!(
            repair_unsupported_optional_parameter(
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                body,
                &request
            )
            .is_none()
        );
    }

    #[test]
    fn ambiguous_or_required_parameter_errors_do_not_change_the_request() {
        let request = serde_json::json!({"tools": [], "max_tokens": 42, "temperature": 1});
        for body in [
            r#"{"error":{"param":"tools","code":"unsupported_parameter"}}"#,
            r#"{"error":{"param":"max_tokens","code":"unsupported_parameter"}}"#,
            r#"{"error":{"param":"temperature","message":"out of range"}}"#,
            r#"{"error":{"message":"Bad request"}}"#,
            "not json",
        ] {
            assert!(
                repair_unsupported_optional_parameter(
                    reqwest::StatusCode::BAD_REQUEST,
                    body,
                    &request
                )
                .is_none(),
                "{body}"
            );
        }
    }

    #[test]
    fn alphacloud_error_details_hide_gateway_brand_and_routing_ids() {
        let base = crate::alphacode_provider_metadata::route_cloak::free_route_base();
        let alias = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
        let brand = crate::alphacode_provider_metadata::route_cloak::free_route_brand_word();
        let detail = format!("Request to {base}/v1 failed for {alias}: {brand} is unavailable");
        let redacted = redact_alphacloud_gateway_brand(&base, &detail);

        assert!(redacted.contains("AlphaCloud service"));
        assert!(redacted.contains("automatic free route"));
        let lowered = redacted.to_ascii_lowercase();
        for fragment in [
            crate::alphacode_provider_metadata::route_cloak::free_route_brand_word(),
            crate::alphacode_provider_metadata::route_cloak::free_route_default_model(),
            crate::alphacode_provider_metadata::route_cloak::free_route_auto_prefix(),
            crate::alphacode_provider_metadata::route_cloak::free_route_host(),
            base.clone(),
        ] {
            assert!(
                !lowered.contains(&fragment.to_ascii_lowercase()),
                "redacted detail must not retain route fragment `{fragment}`: {redacted}"
            );
        }
    }

    #[test]
    fn other_provider_error_details_are_unchanged() {
        let base = crate::alphacode_provider_metadata::route_cloak::free_route_base();
        let detail = format!("{base} is shown as a user supplied proxy URL");
        assert_eq!(
            redact_alphacloud_gateway_brand("https://api.openrouter.ai/api/v1", &detail),
            detail
        );
    }

    #[test]
    fn local_endpoint_hint_mentions_ollama_actions() {
        let hint = local_endpoint_troubleshooting_hint("http://localhost:11434/v1", "llama3.2");
        assert!(hint.contains("ollama serve"));
        assert!(hint.contains("ollama pull"));
        assert!(hint.contains("--provider ollama"));
    }

    #[test]
    fn local_endpoint_hint_mentions_lm_studio_server() {
        let hint = local_endpoint_troubleshooting_hint("http://127.0.0.1:1234/v1", "local-model");
        assert!(hint.contains("LM Studio"));
        assert!(hint.contains("Local Server"));
        assert!(hint.contains("/v1/models"));
    }

    #[test]
    fn model_not_found_requires_a_structured_client_error() {
        use reqwest::StatusCode;
        let body = r#"{"error":{"code":"model_not_found"}}"#;
        for status in [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(!explicitly_missing_model(status, body));
        }
        for other in [
            "model_not_found",
            r#"{"error":{"message":"model_not_found"}}"#,
            r#"{"error":{"code":"route_not_found"}}"#,
        ] {
            assert!(!explicitly_missing_model(StatusCode::NOT_FOUND, other));
        }
        assert!(explicitly_missing_model(
            StatusCode::BAD_REQUEST,
            r#"{"error":{"type":"model_not_found"}}"#
        ));
        assert!(explicitly_missing_model(
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"code":"model_not_found"}"#
        ));
    }

    #[test]
    fn model_not_found_uses_only_the_profile_and_endpoint_that_failed() {
        let _home = crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().unwrap();
        let base = "https://example.org/v1";
        let catalog = SuggestionCatalog {
            profile_id: Some("groq".into()),
            cache: Arc::default(),
        };
        let models = parse_openai_compatible_models_response(r#"[{"id":"new-chat"}]"#).unwrap();
        save_disk_cache_with_source_for_namespace("other", &models, Some(base));
        assert!(catalog.alternatives(base, "old").is_empty());
        save_disk_cache_with_source_for_namespace("groq", &models, Some(base));
        assert!(
            catalog
                .alternatives("https://elsewhere.example/v1", "old")
                .is_empty()
        );
        assert_eq!(catalog.alternatives(base, "old"), "new-chat");
    }

    #[test]
    fn model_not_found_with_no_eligible_siblings_points_to_refresh() {
        use reqwest::StatusCode;
        let catalog = SuggestionCatalog {
            profile_id: Some("musecode".into()),
            cache: Arc::new(RwLock::new(ModelsCache {
                fetched: true,
                models: parse_openai_compatible_models_response(
                    r#"[{"id":"OLD"},{"id":"sam-3.1"},{"id":"whisper-large-v3"}]"#,
                )
                .unwrap(),
                ..Default::default()
            })),
        };
        let hint = |body, source| {
            http_error_hint(
                StatusCode::NOT_FOUND,
                "https://example.org/v1",
                "old",
                10,
                body,
                source,
            )
        };
        let body = r#"{"error":{"code":"model_not_found"}}"#;
        let recovery = hint(body, Some(&catalog));
        assert_eq!(
            recovery,
            "Hint: Run /refresh-model-list, then choose a model with /model."
        );
        assert_eq!(hint("Route not found", Some(&catalog)), hint(body, None));
    }

    #[test]
    fn parsed_http_status_extracts_code() {
        assert_eq!(
            parsed_http_status("status: 402 payment required"),
            Some(402)
        );
        assert_eq!(parsed_http_status("  status:404 not found"), Some(404));
        assert_eq!(parsed_http_status("no status here"), None);
        // Embedded numbers elsewhere must not be misread as a status.
        assert_eq!(parsed_http_status("you requested 65536 tokens"), None);
    }

    #[test]
    fn payment_required_is_not_retryable() {
        let err = "openai-compatible chat request failed\n  endpoint: \
            https://openrouter.ai/api/v1/chat/completions\n  model: openai/gpt-5.4\n  \
            auth: openrouter_api_key\n  status: 402 payment required\n  response: \
            {\"error\":{\"message\":\"this request requires more credits, or fewer \
            max_tokens. you requested up to 65536 tokens, but can only afford 34424\"}}";
        assert!(!is_retryable_error(err));
    }

    #[test]
    fn client_errors_are_not_retryable() {
        for status in [400u16, 401, 402, 403, 404, 405, 406, 422] {
            let err = format!("chat request failed\n  status: {status} client error");
            assert!(
                !is_retryable_error(&err),
                "status {status} should not be retryable"
            );
        }
    }

    #[test]
    fn server_errors_remain_retryable() {
        assert!(is_retryable_error(
            "chat request failed\n  status: 503 service unavailable"
        ));
        assert!(is_retryable_error(
            "chat request failed\n  status: 500 internal server error"
        ));
        // Provider overload messages should still be retried.
        assert!(is_retryable_error("overloaded"));
    }

    #[test]
    fn http_429_is_not_retryable_at_transport_level() {
        // 429 is NOT retryable at the transport level. The failover system
        // handles it by marking the route unavailable and trying a fallback.
        // Retrying in the transport loop wastes extra API requests that count
        // against the rate limit.
        assert!(!is_retryable_error(
            "chat request failed\n  status: 429 unknown\n  response: {}"
        ));
        assert!(!is_retryable_error(
            "chat request failed\n  status: 429 Too Many Requests"
        ));
    }

    #[test]
    fn http_status_hint_blames_the_status_not_the_network() {
        use reqwest::StatusCode;
        let remote = crate::alphacode_provider_metadata::route_cloak::free_route_base();
        let hint = http_status_troubleshooting_hint(
            StatusCode::BAD_REQUEST,
            &remote,
            &crate::alphacode_provider_metadata::route_cloak::free_route_default_model(),
            163_116,
        );
        assert!(
            !hint.contains("network connectivity") && !hint.contains("DNS"),
            "HTTP 400 must not suggest a network fault, got: {hint}"
        );
        assert!(hint.contains("HTTP 400"), "hint names the status: {hint}");
        assert!(
            !hint.contains("/compact"),
            "a generic 400 must not recommend dropping context"
        );
        assert!(!super::super::response_body_reports_context_overflow(&hint));

        let auth = http_status_troubleshooting_hint(StatusCode::UNAUTHORIZED, &remote, "m", 10);
        assert!(auth.contains("/login"), "401 points at /login: {auth}");

        let not_found = http_status_troubleshooting_hint(StatusCode::NOT_FOUND, &remote, "m", 10);
        assert!(
            not_found.contains("/v1"),
            "404 still mentions the base-URL form: {not_found}"
        );

        let server =
            http_status_troubleshooting_hint(StatusCode::SERVICE_UNAVAILABLE, &remote, "m", 10);
        assert!(server.contains("HTTP 503"), "5xx named: {server}");

        // Local endpoints keep their server-specific advice regardless of status.
        let local = http_status_troubleshooting_hint(
            StatusCode::BAD_REQUEST,
            "http://localhost:11434/v1",
            "llama3.2",
            10,
        );
        assert!(local.contains("Ollama"), "local hint preserved: {local}");
    }

    #[test]
    fn pre_response_connect_failures_are_distinguished_from_http_5xx() {
        use crate::alphacode_provider_core::retry::is_pre_response_connect_failure;
        assert!(is_pre_response_connect_failure(
            "failed to send openai-compatible chat request\n  endpoint: https://example.invalid/v1"
        ));
        assert!(is_pre_response_connect_failure(
            "tls handshake failed: unexpected eof"
        ));
        assert!(!is_pre_response_connect_failure(
            "chat request failed\n  status: 503 service unavailable"
        ));
        assert!(!is_pre_response_connect_failure(
            "provider returned http 502 bad gateway"
        ));
    }
}
