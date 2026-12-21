//! Websocket continuation.
use super::*;

/// Result of trying to continue on a persistent WebSocket connection
pub(in crate::alphacode_provider_openai_runtime) enum PersistentWsResult {
    Success,
    NotAvailable,
    Failed(String),
}

/// Try to continue a conversation on an existing persistent WebSocket connection
/// using `previous_response_id` to send only incremental input.
pub(in crate::alphacode_provider_openai_runtime) async fn try_persistent_ws_continuation(
    persistent_ws: &Arc<Mutex<Option<PersistentWsState>>>,
    request: &Value,
    input: &[Value],
    input_item_count: usize,
    tx: &mpsc::Sender<Result<StreamEvent>>,
) -> PersistentWsResult {
    let request_model = openai_request_model(request);
    let mut guard = persistent_ws.lock().await;
    // Keep an in-flight chain out of the cache. Cancellation can drop this
    // future at any await, leaving the socket with an unread partial response.
    let mut state = match guard.take() {
        Some(s) => s,
        None => {
            log_openai_stream_lifecycle(
                crate::alphacode_base::logging::LogLevel::Info,
                "persistent_reuse_unavailable_detail",
                vec![
                    ("model", request_model.clone()),
                    ("reason", "no_state".to_string()),
                ],
            );
            return PersistentWsResult::NotAvailable;
        }
    };

    // Check connection age - reconnect before the 60-min server limit
    if state.connected_at.elapsed() >= Duration::from_secs(WEBSOCKET_PERSISTENT_MAX_AGE_SECS) {
        crate::alphacode_base::logging::info("Persistent WS connection too old; forcing reconnect");
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Info,
            "persistent_state_reset",
            vec![
                ("model", request_model.clone()),
                ("reason", "max_age".to_string()),
                (
                    "max_age_secs",
                    WEBSOCKET_PERSISTENT_MAX_AGE_SECS.to_string(),
                ),
            ],
        );
        return PersistentWsResult::NotAvailable;
    }

    if persistent_ws_idle_needs_healthcheck(state.last_activity_at.elapsed()) {
        emit_status_detail(tx, "checking websocket").await;
    }

    match ensure_persistent_ws_is_healthy(&mut state, true).await {
        Ok(PersistentWsHealth::Healthy) => {}
        Ok(PersistentWsHealth::Reconnect {
            reset_reason,
            detail,
        }) => {
            crate::alphacode_base::logging::info(&format!(
                "Persistent WS healthcheck requested reconnect before reuse: {}",
                detail
            ));
            log_openai_stream_lifecycle(
                crate::alphacode_base::logging::LogLevel::Info,
                "persistent_state_reset",
                vec![
                    ("model", request_model.clone()),
                    ("reason", reset_reason.to_string()),
                    ("source", "request_reuse".to_string()),
                    ("detail", detail),
                ],
            );
            return PersistentWsResult::NotAvailable;
        }
        Err(err) => {
            crate::alphacode_base::logging::warn(&format!(
                "Persistent WS healthcheck failed: {}; forcing reconnect",
                err
            ));
            log_openai_stream_lifecycle(
                crate::alphacode_base::logging::LogLevel::Warn,
                "persistent_state_reset",
                vec![
                    ("model", request_model.clone()),
                    ("reason", "healthcheck_failed".to_string()),
                    ("source", "request_reuse".to_string()),
                    ("error", err.to_string()),
                ],
            );
            return PersistentWsResult::NotAvailable;
        }
    }

    // The input array must be strictly growing for continuation to make sense.
    // If the input_item_count is less than or equal to last time, the conversation
    // was reset (e.g., after compaction) - we need a fresh connection.
    if input_item_count <= state.last_input_item_count {
        let last_input_item_count = state.last_input_item_count;
        crate::alphacode_base::logging::info(&format!(
            "Input items didn't grow ({} <= {}); conversation may have been compacted, reconnecting",
            input_item_count, last_input_item_count
        ));
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Info,
            "persistent_state_reset",
            vec![
                ("model", request_model.clone()),
                ("reason", "input_not_growing".to_string()),
                ("input_item_count", input_item_count.to_string()),
                ("last_input_item_count", last_input_item_count.to_string()),
            ],
        );
        return PersistentWsResult::NotAvailable;
    }

    // Compute incremental items: everything after the last_input_item_count.
    //
    // When continuing with `previous_response_id`, OpenAI already has every
    // output item produced by that previous response, including native
    // reasoning store items (`rs_...`). Replaying those items in the next delta
    // makes the API reject the request with "Duplicate item found with id
    // rs_...". The full input still needs reasoning items for fresh requests,
    // but deltas must only contain genuinely new client-side input/tool
    // callbacks.
    let (incremental_items, skipped_reasoning_items) =
        persistent_ws_incremental_items(input, state.last_input_item_count);
    if skipped_reasoning_items > 0 {
        crate::alphacode_base::logging::info(&format!(
            "Skipped {} reasoning item(s) in persistent WS continuation delta to avoid duplicate rs_* replay",
            skipped_reasoning_items
        ));
    }
    if incremental_items.is_empty() {
        crate::alphacode_base::logging::info("No incremental items to send; need fresh request");
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Info,
            "persistent_state_reset",
            vec![
                ("model", request_model.clone()),
                ("reason", "empty_incremental_items".to_string()),
            ],
        );
        return PersistentWsResult::NotAvailable;
    }

    let incremental_stats = summarize_ws_input(&incremental_items);
    let previous_response_id = state.last_response_id.clone();
    let request_prompt_cache_key_hash = request
        .get("prompt_cache_key")
        .map(crate::alphacode_provider_core::fingerprint::stable_hash_json);
    let usage_snapshot = crate::alphacode_base::usage::get_openai_usage_sync();
    crate::alphacode_base::logging::info(&format!(
        "OpenAI limit diag: attempting persistent WS reuse previous_response_id_present={} usage=({}) state=({})",
        !previous_response_id.is_empty(),
        usage_snapshot.diagnostic_fields(),
        state.diag_snapshot().log_fields()
    ));
    crate::alphacode_base::logging::info(&format!(
        "Persistent WS continuation: previous_response_id={} {} tool_callback={} (was {} now {})",
        previous_response_id,
        incremental_stats.log_fields(),
        incremental_stats.tool_callback_count() > 0,
        state.last_input_item_count,
        input_item_count,
    ));
    log_openai_stream_lifecycle(
        crate::alphacode_base::logging::LogLevel::Info,
        "persistent_reuse_start",
        vec![
            ("model", request_model.clone()),
            ("transport", "websocket".to_string()),
            ("input_item_count", input_item_count.to_string()),
            (
                "last_input_item_count",
                state.last_input_item_count.to_string(),
            ),
            (
                "incremental_item_count",
                incremental_items.len().to_string(),
            ),
            (
                "previous_response_id_present",
                (!previous_response_id.is_empty()).to_string(),
            ),
            (
                "tool_callback",
                (incremental_stats.tool_callback_count() > 0).to_string(),
            ),
            ("request_kind", "ws_delta".to_string()),
            ("cache_namespace", "previous_response_delta".to_string()),
            (
                "prompt_cache_key_present",
                request.get("prompt_cache_key").is_some().to_string(),
            ),
            (
                "prompt_cache_key_hash",
                format!("{:?}", request_prompt_cache_key_hash),
            ),
            (
                "prompt_cache_retention",
                request
                    .get("prompt_cache_retention")
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "null".to_string()),
            ),
            (
                "service_tier",
                request
                    .get("service_tier")
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "null".to_string()),
            ),
        ],
    );

    // Build the incremental request - only include new items + previous_response_id
    let mut continuation_request = serde_json::json!({
        "type": "response.create",
        "previous_response_id": previous_response_id,
        "input": incremental_items,
    });

    // Copy over model, tools, and other settings from the original request
    if let Some(model) = request.get("model") {
        continuation_request["model"] = model.clone();
    }
    if let Some(tools) = request.get("tools") {
        continuation_request["tools"] = tools.clone();
    }
    if let Some(tool_choice) = request.get("tool_choice") {
        continuation_request["tool_choice"] = tool_choice.clone();
    }
    if let Some(instructions) = request.get("instructions") {
        continuation_request["instructions"] = instructions.clone();
    }
    if let Some(max_output_tokens) = request.get("max_output_tokens") {
        continuation_request["max_output_tokens"] = max_output_tokens.clone();
    }
    if let Some(reasoning) = request.get("reasoning") {
        continuation_request["reasoning"] = reasoning.clone();
    }
    if let Some(context_management) = request.get("context_management") {
        continuation_request["context_management"] = context_management.clone();
    }
    if let Some(include) = request.get("include") {
        continuation_request["include"] = include.clone();
    }
    if let Some(service_tier) = request.get("service_tier") {
        continuation_request["service_tier"] = service_tier.clone();
    }
    if let Some(prompt_cache_key) = request.get("prompt_cache_key") {
        continuation_request["prompt_cache_key"] = prompt_cache_key.clone();
    }
    if let Some(prompt_cache_retention) = request.get("prompt_cache_retention") {
        continuation_request["prompt_cache_retention"] = prompt_cache_retention.clone();
    }
    continuation_request["store"] = serde_json::json!(false);
    continuation_request["parallel_tool_calls"] = serde_json::json!(false);

    let continuation_tool_count = continuation_request
        .get("tools")
        .and_then(|tools| tools.as_array())
        .map(|tools| tools.len())
        .unwrap_or(0);
    let prompt_cache_key_hash = continuation_request
        .get("prompt_cache_key")
        .map(crate::alphacode_provider_core::fingerprint::stable_hash_json);
    let model_for_fingerprint = continuation_request
        .get("model")
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
        let continuation_tools = continuation_request
            .get("tools")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([]));
        let continuation_instructions = continuation_request.get("instructions").cloned();
        let continuation_payload = serde_json::json!({
            "type": continuation_request.get("type"),
            "previous_response_id_hash": crate::alphacode_provider_core::fingerprint::stable_hash_str(&previous_response_id),
            "model": continuation_request.get("model"),
            "instructions": continuation_request.get("instructions"),
            "input": &incremental_items,
            "tools": continuation_request.get("tools"),
            "tool_choice": continuation_request.get("tool_choice"),
            "parallel_tool_calls": continuation_request.get("parallel_tool_calls"),
            "reasoning": continuation_request.get("reasoning"),
            "context_management": continuation_request.get("context_management"),
            "include": continuation_request.get("include"),
            "service_tier": continuation_request.get("service_tier"),
            "prompt_cache_key": continuation_request.get("prompt_cache_key"),
            "prompt_cache_retention": continuation_request.get("prompt_cache_retention"),
        });
        crate::alphacode_provider_core::fingerprint::log_provider_canonical_input(
            "openai",
            model_for_fingerprint,
            "openai_responses_ws_delta",
            &continuation_payload,
            &incremental_items,
            continuation_instructions.as_ref(),
            Some(&continuation_tools),
            Some(continuation_tool_count),
            &[
                (
                    "previous_response_id_present",
                    (!previous_response_id.is_empty()).to_string(),
                ),
                ("input_item_count", input_item_count.to_string()),
                (
                    "last_input_item_count",
                    state.last_input_item_count.to_string(),
                ),
                (
                    "incremental_item_count",
                    incremental_items.len().to_string(),
                ),
                ("request_kind", "ws_delta".to_string()),
                ("cache_namespace", "previous_response_delta".to_string()),
                ("transport_mode", "websocket".to_string()),
                (
                    "prompt_cache_key_present",
                    continuation_request
                        .get("prompt_cache_key")
                        .is_some()
                        .to_string(),
                ),
                (
                    "prompt_cache_key_hash",
                    format!("{:?}", prompt_cache_key_hash),
                ),
                (
                    "prompt_cache_retention",
                    continuation_request
                        .get("prompt_cache_retention")
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "null".to_string()),
                ),
                (
                    "service_tier",
                    continuation_request
                        .get("service_tier")
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "null".to_string()),
                ),
            ],
        );
    }

    let request_text = match serde_json::to_string(&continuation_request) {
        Ok(t) => t,
        Err(e) => return PersistentWsResult::Failed(format!("serialize error: {}", e)),
    };

    let _ = tx
        .send(Ok(StreamEvent::ConnectionType {
            connection: "websocket/persistent-reuse".to_string(),
        }))
        .await;

    // Send the continuation request on the existing WebSocket
    let send_started_at = Instant::now();
    emit_connection_phase(
        tx,
        crate::alphacode_message_types::ConnectionPhase::SendingRequest,
    )
    .await;
    crate::alphacode_provider_core::request_audit::record_operation(
        &state.audit_origin,
        "WS",
        "websocket_inference",
    );
    if let Err(e) = state
        .ws_stream
        .send(WsMessage::Text(request_text.into()))
        .await
    {
        return PersistentWsResult::Failed(format!("send error: {}", e));
    }
    emit_connection_phase(
        tx,
        crate::alphacode_message_types::ConnectionPhase::WaitingForResponse,
    )
    .await;
    state.last_activity_at = Instant::now();
    crate::alphacode_base::logging::info(&format!(
        "Persistent WS continuation request sent in {}ms ({})",
        send_started_at.elapsed().as_millis(),
        incremental_stats.log_fields(),
    ));

    // Stream the response, extracting the new response_id
    let mut saw_text_delta = false;
    let mut streaming_tool_calls = HashMap::new();
    let mut completed_tool_items = HashSet::new();
    let mut saw_response_completed = false;
    let mut consumer_dropped = false;
    let mut pending: VecDeque<StreamEvent> = VecDeque::new();
    let mut new_response_id: Option<String> = None;
    let stream_started = Instant::now();
    let mut last_api_activity_at = stream_started;
    let mut saw_api_activity = false;
    let mut logged_first_server_event = false;
    let ws_completion_timeout_secs = effective_ws_completion_timeout_secs(&continuation_request);

    loop {
        if stream_started.elapsed() >= Duration::from_secs(ws_completion_timeout_secs) {
            return PersistentWsResult::Failed("completion timeout".to_string());
        }

        let timeout_secs = match websocket_next_activity_timeout_secs_with_completion(
            stream_started,
            last_api_activity_at,
            saw_api_activity,
            ws_completion_timeout_secs,
        ) {
            Some(timeout_secs) => timeout_secs,
            None => {
                return PersistentWsResult::Failed(format!(
                    "timed out waiting for {} websocket activity on persistent WS ({}s)",
                    websocket_activity_timeout_kind(saw_api_activity),
                    if saw_api_activity {
                        ws_completion_timeout_secs
                    } else {
                        WEBSOCKET_FIRST_EVENT_TIMEOUT_SECS
                    }
                ));
            }
        };
        let next_item =
            match tokio::time::timeout(Duration::from_secs(timeout_secs), state.ws_stream.next())
                .await
            {
                Ok(item) => item,
                Err(_) => {
                    return PersistentWsResult::Failed(format!(
                        "timed out waiting for {} websocket activity on persistent WS ({}s)",
                        websocket_activity_timeout_kind(saw_api_activity),
                        timeout_secs
                    ));
                }
            };

        let Some(result) = next_item else {
            if saw_response_completed {
                break;
            }
            return PersistentWsResult::Failed(
                "persistent WS stream ended before response.completed".to_string(),
            );
        };

        match result {
            Ok(WsMessage::Text(text)) => {
                if !logged_first_server_event {
                    emit_connection_phase(
                        tx,
                        crate::alphacode_message_types::ConnectionPhase::Streaming,
                    )
                    .await;
                    crate::alphacode_base::logging::info(&format!(
                        "Persistent WS first server event after {}ms ({})",
                        stream_started.elapsed().as_millis(),
                        incremental_stats.log_fields(),
                    ));
                    logged_first_server_event = true;
                }
                if is_websocket_fallback_notice(&text) {
                    return PersistentWsResult::Failed("server requested fallback".to_string());
                }

                let mut made_api_activity = if saw_api_activity {
                    is_websocket_activity_payload(&text)
                } else {
                    is_websocket_first_activity_payload(&text)
                };

                // Extract response_id from response.created event
                if new_response_id.is_none()
                    && let Ok(val) = serde_json::from_str::<Value>(&text)
                    && val.get("type").and_then(|t| t.as_str()) == Some("response.created")
                    && let Some(id) = val
                        .get("response")
                        .and_then(|r| r.get("id"))
                        .and_then(|id| id.as_str())
                {
                    new_response_id = Some(id.to_string());
                    crate::alphacode_base::logging::info(&format!(
                        "Persistent WS got new response_id after {}ms: {} ({})",
                        stream_started.elapsed().as_millis(),
                        id,
                        incremental_stats.log_fields(),
                    ));
                    let usage_snapshot = crate::alphacode_base::usage::get_openai_usage_sync();
                    if usage_snapshot.exhausted() {
                        crate::alphacode_base::logging::warn(&format!(
                            "OpenAI limit diag: persistent WS reuse accepted request while local usage indicates exhausted usage=({}) state=({})",
                            usage_snapshot.diagnostic_fields(),
                            state.diag_snapshot().log_fields()
                        ));
                    }
                }

                if let Some(event) = parse_openai_response_event(
                    &text,
                    &mut saw_text_delta,
                    &mut streaming_tool_calls,
                    &mut completed_tool_items,
                    &mut pending,
                ) {
                    if is_stream_activity_event(&event) {
                        made_api_activity = true;
                    }
                    if matches!(event, StreamEvent::MessageEnd { .. }) {
                        saw_response_completed = true;
                    }
                    if let StreamEvent::Error { ref message, .. } = event
                        && is_retryable_error(&message.to_lowercase())
                    {
                        return PersistentWsResult::Failed(format!("stream error: {}", message));
                    }
                    if tx.send(Ok(event)).await.is_err() {
                        consumer_dropped = true;
                        break;
                    }
                }
                while let Some(event) = pending.pop_front() {
                    if is_stream_activity_event(&event) {
                        made_api_activity = true;
                    }
                    if matches!(event, StreamEvent::MessageEnd { .. }) {
                        saw_response_completed = true;
                    }
                    if tx.send(Ok(event)).await.is_err() {
                        consumer_dropped = true;
                        break;
                    }
                }
                if consumer_dropped {
                    break;
                }
                if made_api_activity {
                    saw_api_activity = true;
                    let now = Instant::now();
                    last_api_activity_at = now;
                    state.last_activity_at = now;
                }
                if saw_response_completed {
                    break;
                }
            }
            Ok(WsMessage::Ping(payload)) => {
                let _ = state.ws_stream.send(WsMessage::Pong(payload)).await;
                state.last_activity_at = Instant::now();
            }
            Ok(WsMessage::Close(_)) => {
                if saw_response_completed {
                    break;
                }
                return PersistentWsResult::Failed("server closed connection".to_string());
            }
            Ok(WsMessage::Pong(_)) | Ok(_) => {}
            Err(e) => {
                return PersistentWsResult::Failed(format!("ws error: {}", e));
            }
        }
    }

    // A soft interrupt drops the stream consumer while OpenAI may already have
    // created a response containing tool calls. That response cannot safely be
    // used as `previous_response_id`: local history may not contain every
    // function call, leaving one open on the server and causing the next request
    // to fail with "No tool output found for function call ...". A completed
    // response is reusable only if its consumer received the completion event.
    if !persistent_ws_response_is_reusable(consumer_dropped, saw_response_completed) {
        let reason = if consumer_dropped {
            "consumer_dropped_before_response_completed"
        } else {
            "response_incomplete"
        };
        crate::alphacode_base::logging::info(&format!(
            "Persistent WS response is not reusable (consumer_dropped={}, response_completed={}); clearing response chain",
            consumer_dropped, saw_response_completed
        ));
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Info,
            "persistent_state_reset",
            vec![
                ("model", request_model),
                ("reason", reason.to_string()),
                ("consumer_dropped", consumer_dropped.to_string()),
                ("response_completed", saw_response_completed.to_string()),
            ],
        );
        return PersistentWsResult::Success;
    }

    // Update persistent state for next turn
    if let Some(resp_id) = new_response_id {
        state.last_response_id = resp_id;
        state.last_input_item_count = input_item_count;
        state.message_count += 1;
        state.last_activity_at = Instant::now();
        state.last_response_completed_at = Instant::now();
        crate::alphacode_base::logging::info(&format!(
            "Persistent WS continuation success after {}ms (chain length: {}, {})",
            stream_started.elapsed().as_millis(),
            state.message_count,
            incremental_stats.log_fields(),
        ));
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Info,
            "persistent_reuse_stream_complete",
            vec![
                ("model", request_model),
                ("transport", "websocket".to_string()),
                ("chain_length", state.message_count.to_string()),
                (
                    "elapsed_ms",
                    stream_started.elapsed().as_millis().to_string(),
                ),
            ],
        );
        *guard = Some(state);
        PersistentWsResult::Success
    } else {
        // Got response but no response_id - can't chain further
        crate::alphacode_base::logging::warn(
            "Persistent WS: no response_id in response; breaking chain",
        );
        log_openai_stream_lifecycle(
            crate::alphacode_base::logging::LogLevel::Warn,
            "persistent_state_reset",
            vec![
                ("model", request_model),
                ("reason", "missing_response_id".to_string()),
                (
                    "elapsed_ms",
                    stream_started.elapsed().as_millis().to_string(),
                ),
            ],
        );
        PersistentWsResult::Success
    }
}
