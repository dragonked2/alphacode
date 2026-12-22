//! Http transport.
use super::*;

#[expect(
    clippy::too_many_arguments,
    reason = "stream retry helper needs auth/session/runtime knobs together and is kept local for clarity"
)]
pub(super) async fn run_stream_with_retries(
    client: Client,
    initial_token: String,
    is_oauth: bool,
    mut request: ApiRequest,
    tx: mpsc::Sender<Result<StreamEvent>>,
    credentials: Arc<RwLock<Option<CachedCredentials>>>,
    model_name: String,
    oauth_session_id: String,
    model_state: Arc<std::sync::RwLock<String>>,
) {
    let mut token = initial_token;
    let mut last_error = None;
    let mut next_retry_delay = None;
    let mut attempted_forced_refresh = false;
    let original_model = model_name.clone();
    let mut model_name = model_name;
    // Track every model id we have already attempted so a retired/renamed
    // model only falls back to genuinely new candidates.
    let mut tried_models: Vec<String> = vec![original_model.clone()];
    let mut request_body: Option<bytes::Bytes> = None;

    let (key_env, key_file) = crate::provider::anthropic::anthropic_api_key_source();
    let key_count = if is_oauth {
        0
    } else {
        crate::alphacode_provider_env::load_api_keys_from_env_or_config(key_env, key_file).len()
    };
    let max_attempts =
        crate::alphacode_provider_core::retry::stream_max_attempts().max(key_count as u32);
    let mut skip_backoff_once = false;
    for attempt in 0..max_attempts {
        if tx.is_closed() {
            return;
        }
        if attempt > 0 {
            // Backoff: prefer the server's Retry-After hint, otherwise fall back
            // to the unified retry policy (5s base for rate limits, 1s base for
            // 5xx/transport, doubled per attempt with +/-20% jitter, capped at 180s).
            let hint = next_retry_delay.take();
            let reason = crate::alphacode_provider_core::retry::RetryReason::TransportFault;
            let delay = if skip_backoff_once {
                std::time::Duration::ZERO
            } else {
                crate::alphacode_provider_core::retry::backoff_for(reason, attempt - 1, hint)
            };
            skip_backoff_once = false;
            if let Err(e) = tx
                .send(Ok(StreamEvent::ConnectionPhase {
                    phase: crate::alphacode_message_types::ConnectionPhase::Retrying {
                        attempt: attempt + 1,
                        max: max_attempts,
                    },
                }))
                .await
            {
                tracing::debug!("Failed to send retry phase event: {}", e);
            }
            if !crate::alphacode_provider_core::retry::wait_for_stream_retry(&tx, delay).await {
                return;
            }
            crate::alphacode_base::logging::info(&format!(
                "Retrying Anthropic API request (attempt {}/{})",
                attempt + 1,
                max_attempts
            ));
        }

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
            token.clone(),
            is_oauth,
            request.clone(),
            &mut request_body,
            attempt_tx,
            &model_name,
            &oauth_session_id,
        )
        .await
        {
            Ok(()) => {
                let _ = attempt_guard.finish().await;
                return; // Success
            }
            Err(e) => {
                let saw_output = attempt_guard.finish().await;
                // An interrupted generation belongs to the turn recovery path.
                if saw_output {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
                // Use the full anyhow source chain ({:#}) rather than just the top
                // context. The underlying cause (e.g. the HTTP/2 "stream error" or
                // a connection reset) lives deeper than "Failed to send request to
                // Anthropic API", and the retry classifier needs to see it.
                let error_str = format!("{e:#}").to_lowercase();

                // API keys are independent quota buckets. When one stalls,
                // is rate limited, or exhausts quota before emitting content,
                // cool it down and retry the same request with another key.
                // OAuth tokens keep their existing refresh path below.
                let hard_quota =
                    crate::alphacode_provider_core::retry::is_hard_quota_error(&error_str);
                let retryable = is_retryable_error(&error_str);
                if !is_oauth
                    && attempt + 1 < max_attempts
                    && (hard_quota || retryable)
                    && let Some(next) = (if hard_quota {
                        crate::alphacode_provider_env::note_api_key_quota_error_for_key(
                            key_env,
                            key_file,
                            &token,
                            crate::alphacode_provider_core::retry_after::retry_after_from_error(&e),
                        )
                    } else {
                        crate::alphacode_provider_env::note_api_key_transient_error_for_key(
                            key_env,
                            key_file,
                            &token,
                            crate::alphacode_provider_core::retry_after::retry_after_from_error(&e),
                        )
                    })
                    && let Some(next_token) =
                        crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                            key_env, key_file,
                        )
                        .get(next)
                        .cloned()
                {
                    token = next_token;
                    next_retry_delay = None;
                    skip_backoff_once = true;
                    crate::alphacode_base::logging::info(
                        "Anthropic credential failed; retrying with another configured API key",
                    );
                    last_error = Some(e);
                    continue;
                }

                // OAuth auth failures: force refresh and retry once immediately.
                if is_oauth && is_oauth_auth_error(&error_str) && !attempted_forced_refresh {
                    attempted_forced_refresh = true;
                    crate::alphacode_base::logging::info(
                        "Anthropic OAuth authentication failed, forcing token refresh...",
                    );
                    let _ = tx
                        .send(Ok(StreamEvent::ConnectionPhase {
                            phase: crate::alphacode_message_types::ConnectionPhase::Authenticating,
                        }))
                        .await;
                    match force_refresh_oauth_token(Arc::clone(&credentials)).await {
                        Ok(refreshed_token) => {
                            crate::alphacode_base::logging::info(
                                "Forced OAuth token refresh succeeded, retrying request.",
                            );
                            token = refreshed_token;
                            last_error = Some(e);
                            continue;
                        }
                        Err(refresh_err) => {
                            let _ = tx
                                .send(Err(anyhow::anyhow!(
                                    "{}\n\nAutomatic Claude OAuth refresh failed: {}\nRun `alphacode login --provider claude` (preferred) or `claude`, then retry.",
                                    e,
                                    refresh_err
                                )))
                                .await;
                            return;
                        }
                    }
                }

                // Model not found (e.g. a retired or renamed model id): the
                // server rejects the request up front with a 404 before any
                // output streams. Transparently fall back to the *best* available
                // model so the in-flight request still completes instead of
                // hard-failing, and persist the switch so later turns reuse the
                // working model. The fallback honors any server "Please use X"
                // recommendation, then the curated flagship-first quality order,
                // and never downgrades to a cheaper tier when a stronger model is
                // available (see `anthropic_fallback_model`).
                if is_model_not_found_error(&error_str)
                    && !saw_output
                    && let Some(fallback) = anthropic_fallback_model(&tried_models, &error_str)
                {
                    crate::alphacode_base::logging::warn(&format!(
                        "Anthropic model '{}' is not available ({}); retrying with fallback '{}'",
                        model_name, e, fallback
                    ));
                    // Surface the substitution so the user is not silently moved
                    // to a different model than they selected.
                    let _ = tx
                        .send(Ok(StreamEvent::StatusDetail {
                            detail: format!(
                                "⚠ '{}' is unavailable; falling back to '{}'",
                                strip_1m_suffix(&model_name),
                                strip_1m_suffix(&fallback)
                            ),
                        }))
                        .await;
                    request.model = strip_1m_suffix(&fallback).to_string();
                    request_body = None;
                    *model_state
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = fallback.clone();
                    tried_models.push(fallback.clone());
                    model_name = fallback;
                    last_error = Some(e);
                    continue;
                }

                // Reasoning request rejected (e.g. a model listed with effort or
                // thinking capabilities that the live API does not actually
                // accept: "adaptive thinking is not supported on this model" or
                // "This model does not support the effort parameter."). Self-heal
                // once by stripping the reasoning fields (and restoring an OAuth
                // temperature, which we omit only because thinking was active)
                // and retrying, so a stale capability table degrades gracefully
                // instead of hard-failing.
                if (request.thinking.is_some() || request.output_config.is_some())
                    && !saw_output
                    && is_reasoning_unsupported_error(&error_str)
                {
                    crate::alphacode_base::logging::warn(&format!(
                        "Anthropic model '{}' rejected the reasoning request ({}); retrying without thinking/effort",
                        model_name, e
                    ));
                    request.thinking = None;
                    request.output_config = None;
                    if is_oauth {
                        request.temperature = Some(1.0);
                    }
                    request_body = None;
                    last_error = Some(e);
                    continue;
                }

                // Check if this is a transient/retryable error
                if is_retryable_error(&error_str)
                    && attempt + 1 < max_attempts
                    && !crate::alphacode_provider_core::retry_after::requires_manual_retry(&e)
                {
                    crate::alphacode_base::logging::info(&format!(
                        "Transient error, will retry: {}",
                        e
                    ));
                    next_retry_delay =
                        crate::alphacode_provider_core::retry_after::retry_after_from_error(&e);
                    last_error = Some(e);
                    continue;
                }

                // Non-retryable or final attempt
                if is_oauth && is_oauth_auth_error(&error_str) {
                    let _ = tx
                        .send(Err(anyhow::anyhow!(
                            "{}\n\nClaude OAuth authentication failed. Run `alphacode login --provider claude` (preferred) or `claude`, then retry.",
                            e
                        )))
                        .await;
                } else {
                    let e = if attempt + 1 == max_attempts {
                        crate::alphacode_provider_core::retry::stream_retry_limit_reached(
                            e,
                            max_attempts,
                        )
                    } else {
                        e
                    };
                    if let Err(send_err) = tx.send(Err(e)).await {
                        tracing::debug!("Failed to send error event: {}", send_err);
                    }
                }
                return;
            }
        }
    }

    // All retries exhausted
    if let Some(e) = last_error {
        let _ = tx
            .send(Err(
                crate::alphacode_provider_core::retry::stream_retry_limit_reached(e, max_attempts),
            ))
            .await;
    }
}

pub(super) async fn force_refresh_oauth_token(
    credentials: Arc<RwLock<Option<CachedCredentials>>>,
) -> Result<String> {
    let refresh_from_cache = {
        let cached = credentials.read().await;
        cached
            .as_ref()
            .map(|c| c.refresh_token.clone())
            .filter(|t| !t.is_empty())
    };

    let refresh_token = if let Some(token) = refresh_from_cache {
        token
    } else {
        let loaded = auth::claude::load_credentials()
            .context("Failed to load Claude credentials for forced refresh")?;
        if loaded.refresh_token.is_empty() {
            anyhow::bail!("No refresh token available in Claude credentials");
        }
        loaded.refresh_token
    };

    let active_label =
        auth::claude::active_account_label().unwrap_or_else(auth::claude::primary_account_label);
    let refreshed =
        match oauth::refresh_claude_tokens_for_account(&refresh_token, &active_label).await {
            Ok(refreshed) => refreshed,
            Err(err) => {
                anyhow::bail!("OAuth refresh endpoint rejected the refresh token: {err:#}");
            }
        };

    {
        let mut cached = credentials.write().await;
        *cached = Some(CachedCredentials {
            access_token: refreshed.access_token.clone(),
            refresh_token: refreshed.refresh_token,
            expires_at: refreshed.expires_at,
        });
    }

    Ok(refreshed.access_token)
}

/// Stream the response from Anthropic API
#[allow(clippy::too_many_arguments)]
pub(super) async fn stream_response(
    client: Client,
    token: String,
    is_oauth: bool,
    request: ApiRequest,
    request_body: &mut Option<bytes::Bytes>,
    tx: mpsc::Sender<Result<StreamEvent>>,
    model_name: &str,
    oauth_session_id: &str,
) -> Result<()> {
    use crate::alphacode_message_types::ConnectionPhase;
    let requested_model_base = strip_1m_suffix(&request.model).to_ascii_lowercase();
    if std::env::var("ALPHACODE_ANTHROPIC_DEBUG")
        .map(|v| v == "1")
        .unwrap_or(false)
        && let Ok(json) = serde_json::to_string_pretty(&request)
    {
        crate::alphacode_base::logging::info(&format!("Anthropic request payload:\n{}", json));
    }

    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::SendingRequest,
        }))
        .await;

    let connect_start = std::time::Instant::now();
    // Scale the idle budget by the request's reasoning effort, like the
    // other runtimes: high-effort turns think silently far longer than the
    // flat base budget before emitting an event.
    let stream_idle_timeout = crate::alphacode_base::provider::stream_idle_timeout_for_effort(
        request
            .output_config
            .as_ref()
            .map(|config| config.effort.as_str()),
    );
    // Build request with appropriate auth headers
    let url = build_api_url(is_oauth);

    let mut req = client
        .post(url.as_ref())
        .header("anthropic-version", API_VERSION)
        .header("content-type", "application/json")
        .header(
            "accept",
            if is_oauth {
                "application/json"
            } else {
                "text/event-stream"
            },
        );

    let third_party_base = is_third_party_anthropic_base();

    if is_oauth {
        // OAuth tokens require:
        // 1. Bearer auth (NOT x-api-key)
        // 2. User-Agent matching Claude CLI
        // 3. Multiple beta headers
        // 4. ?beta=true query param (in URL above)
        let beta_header = anthropic_beta_header_with_thinking(
            oauth_beta_headers(model_name),
            request.thinking.is_some(),
        );
        req = apply_oauth_attribution_headers(
            req.header("Authorization", format!("Bearer {}", token))
                .header("User-Agent", CLAUDE_CLI_USER_AGENT)
                .header("anthropic-beta", beta_header),
            oauth_session_id,
        );
    } else if third_party_base {
        // Third-party Anthropic-compatible gateways (e.g. AgentRouter)
        // expect Bearer token auth rather than x-api-key.
        let beta_header = if is_1m_model(model_name) {
            "prompt-caching-2024-07-31,context-1m-2025-08-07"
        } else {
            "prompt-caching-2024-07-31"
        };
        let beta_header =
            anthropic_beta_header_with_thinking(beta_header, request.thinking.is_some());
        req = req
            .header("Authorization", format!("Bearer {}", token))
            .header("anthropic-beta", beta_header);
    } else {
        // Direct API keys use x-api-key
        // Include prompt-caching beta header
        let beta_header = if is_1m_model(model_name) {
            "prompt-caching-2024-07-31,context-1m-2025-08-07"
        } else {
            "prompt-caching-2024-07-31"
        };
        let beta_header =
            anthropic_beta_header_with_thinking(beta_header, request.thinking.is_some());
        req = req
            .header("x-api-key", &token)
            .header("anthropic-beta", beta_header);
    }

    let body = match request_body {
        Some(body) => body.clone(),
        None => {
            let encoded = bytes::Bytes::from(
                serde_json::to_vec(&request).context("Failed to encode Anthropic request")?,
            );
            *request_body = Some(encoded.clone());
            encoded
        }
    };
    let response = crate::alphacode_provider_core::transport::send_stream_request(req.body(body))
        .await
        .context("Failed to send request to Anthropic API")?;

    let connect_ms = connect_start.elapsed().as_millis();
    crate::alphacode_base::logging::info(&format!(
        "HTTP connection established in {}ms (status={})",
        connect_ms,
        response.status()
    ));

    if !response.status().is_success() {
        let status = response.status();
        let retry_after =
            crate::alphacode_provider_core::retry_after::retry_after(response.headers());
        let error_text = crate::alphacode_base::util::http_error_body(response, "HTTP error").await;
        let classification = if status.as_u16() == 429 {
            "rate limit reported to turn recovery"
        } else if status.is_server_error() {
            "server error (will retry)"
        } else {
            "non-retryable client error"
        };
        crate::alphacode_base::logging::warn(&format!(
            "Anthropic API returned {} [{}]: {}",
            status, classification, error_text
        ));
        return Err(
            crate::alphacode_provider_core::retry_after::error_with_retry_after(
                format!("Anthropic API error (status: {}): {}", status, error_text),
                retry_after,
            ),
        );
    }

    let _ = tx
        .send(Ok(StreamEvent::ConnectionPhase {
            phase: ConnectionPhase::WaitingForResponse,
        }))
        .await;

    // Parse SSE stream
    let mut stream = response.bytes_stream();
    let mut buffer = SseBuffer::default();
    let mut utf8 = crate::alphacode_core::util::Utf8StreamDecoder::new();
    let mut sse_state = SseStreamState {
        requested_model_base,
        ..SseStreamState::default()
    };

    // Idle timeout between streamed chunks. Configurable via
    // `[provider] stream_idle_timeout_secs` / `ALPHACODE_STREAM_IDLE_TIMEOUT_SECS`
    // so slow reasoning models don't trip a premature timeout (issue #434).
    'stream: loop {
        let chunk = match tokio::time::timeout(stream_idle_timeout, stream.next()).await {
            Ok(Some(chunk_result)) => chunk_result.context("Error reading stream chunk")?,
            Ok(None) => {
                anyhow::bail!(crate::alphacode_provider_core::turn_stream::INCOMPLETE_STREAM)
            }
            Err(_) => {
                crate::alphacode_base::logging::warn(&format!(
                    "Anthropic SSE stream timed out (no data for {}s)",
                    stream_idle_timeout.as_secs()
                ));
                anyhow::bail!(
                    "Stream read timeout: no data received for {} seconds",
                    stream_idle_timeout.as_secs()
                );
            }
        };
        // Bound pending data before appending, retaining the framing cursor.
        buffer
            .push_bytes(&mut utf8, &chunk)
            .context("Anthropic SSE stream buffer limit exceeded")?;

        // Process complete SSE events
        while let Some(event) = buffer.next_event() {
            let events = process_sse_event(&event, &mut sse_state, is_oauth);
            for stream_event in events {
                if let StreamEvent::Error { ref message, .. } = stream_event
                    && is_retryable_error(&message.to_lowercase())
                {
                    anyhow::bail!("Retryable stream error: {}", message);
                }
                let ended = matches!(stream_event, StreamEvent::MessageEnd { .. });
                if tx.send(Ok(stream_event)).await.is_err() {
                    return Ok(()); // Receiver dropped
                }
                if ended {
                    break 'stream;
                }
            }
        }
    }

    // Send final token usage if we have it
    if sse_state.input_tokens.is_some() || sse_state.output_tokens.is_some() {
        // Log cache usage for debugging
        if sse_state.cache_read_input_tokens.is_some()
            || sse_state.cache_creation_input_tokens.is_some()
        {
            crate::alphacode_base::logging::info(&format!(
                "Prompt cache: read={:?} created={:?}",
                sse_state.cache_read_input_tokens, sse_state.cache_creation_input_tokens
            ));
        }
        let _ = tx
            .send(Ok(StreamEvent::TokenUsage {
                input_tokens: sse_state.input_tokens,
                output_tokens: sse_state.output_tokens,
                cache_read_input_tokens: sse_state.cache_read_input_tokens,
                cache_creation_input_tokens: sse_state.cache_creation_input_tokens,
            }))
            .await;
    }

    Ok(())
}
