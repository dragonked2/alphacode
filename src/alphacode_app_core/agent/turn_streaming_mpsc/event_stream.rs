//! Provider stream consumption and recovery state.
use super::*;

pub(super) struct ReadStreamContext<'a> {
    pub(super) api_start: Instant,
    pub(super) provider_manages_tools: bool,
    pub(super) context_limit_retries: &'a mut u32,
    pub(super) provider_error_continuations: &'a mut u32,
    pub(super) event_tx: &'a mpsc::UnboundedSender<ServerEvent>,
}

pub(super) struct ReadStreamOutput {
    pub(super) text_content: String,
    pub(super) tool_calls: Vec<ToolCall>,
    pub(super) generated_image_contexts: Vec<Vec<ContentBlock>>,
    pub(super) usage_input: Option<u64>,
    pub(super) usage_output: Option<u64>,
    pub(super) usage_cache_read: Option<u64>,
    pub(super) usage_cache_creation: Option<u64>,
    pub(super) saw_message_end: bool,
    pub(super) stop_reason: Option<String>,
    pub(super) sdk_tool_results: std::collections::HashMap<String, (String, bool)>,
    pub(super) provider_name: String,
    pub(super) store_reasoning_content: bool,
    pub(super) reasoning_content: String,
    pub(super) reasoning_signature: String,
    pub(super) openai_reasoning_items: Vec<ContentBlock>,
    pub(super) openai_native_compaction: Option<(String, usize)>,
    pub(super) retry_after_compaction: bool,
    pub(super) retry_after_provider_error: bool,
    pub(super) inline_output_tap: bool,
    pub(super) tool_id_to_name: std::collections::HashMap<String, String>,
}

impl Agent {
    pub(super) async fn read_event_stream(
        &mut self,
        mut stream: crate::alphacode_provider_core::EventStream,
        context: ReadStreamContext<'_>,
    ) -> Result<ReadStreamOutput> {
        let ReadStreamContext {
            api_start,
            provider_manages_tools,
            context_limit_retries,
            provider_error_continuations,
            event_tx,
        } = context;
        let mut text_content = String::new();
        let mut text_wrapped_detected = false;
        // Inline swarm worker output tap: publish a throttled tail of the
        // in-progress assistant text to the bus so a coordinator can render
        // a live inline gallery viewport.
        let inline_output_tap = self.inline_output_tap();
        let mut inline_tap_last = Instant::now()
            .checked_sub(std::time::Duration::from_millis(1000))
            .unwrap_or_else(Instant::now);
        // Throttled "this session is alive" marks while tokens stream, so
        // swarm status can distinguish a busy worker from a dead one
        // without paying a registry lock per token.
        let mut activity_mark_last = Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(Instant::now);
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut current_tool: Option<ToolCall> = None;
        let mut current_tool_input = String::new();
        let mut generated_image_contexts: Vec<Vec<ContentBlock>> = Vec::new();
        let mut usage_input: Option<u64> = None;
        let mut usage_output: Option<u64> = None;
        let mut usage_cache_read: Option<u64> = None;
        let mut usage_cache_creation: Option<u64> = None;
        let mut saw_message_end = false;
        let mut native_tool_started = false;
        let mut stop_reason: Option<String> = None;
        let mut sdk_tool_results: std::collections::HashMap<String, (String, bool)> =
            std::collections::HashMap::new();
        let provider_name = self.provider.name().to_string();
        let store_reasoning_content =
            crate::provider::stores_reasoning_content_for_context(&provider_name);
        let mut reasoning_content = String::new();
        let mut reasoning_signature = String::new();
        // Whether a live reasoning region is currently streaming to the client.
        // Raw reasoning deltas are sent as `ReasoningDelta`; the client owns the
        // dim/italic styling and live partial-line rendering. We close the region
        // (via `ReasoningDone`) before real output or a tool call begins.
        let mut reasoning_open = false;
        // Last time hidden (non-displayed) reasoning activity was relayed
        // to clients as a keepalive; throttles issue #451 keepalives.
        let mut hidden_activity_last = Instant::now();
        let mut openai_reasoning_items: Vec<ContentBlock> = Vec::new();
        let mut openai_native_compaction: Option<(String, usize)> = None;
        let mut tool_id_to_name: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();

        let mut retry_after_compaction = false;
        let mut retry_after_provider_error = false;
        let mut keepalive = stream_keepalive_ticker();
        let dead_stream_timeout =
            crate::alphacode_provider_core::transport::stream_event_watchdog_timeout();
        let mut last_stream_event = Instant::now();
        loop {
            let next_event = std::pin::pin!(stream.next());
            let event = tokio::select! {
                biased;
                _ = self.graceful_shutdown.notified() => {
                    log_agent_provider_stream_lifecycle(
                        logging::LogLevel::Warn,
                        self,
                        "stream_cancelled",
                        api_start,
                        vec![
                            ("mode", "mpsc".to_string()),
                            ("reason", "graceful_shutdown".to_string()),
                        ],
                    );
                    logging::info(
                        "Graceful shutdown/cancel while waiting for API stream event - stopping stream",
                    );
                    break;
                }
                _ = keepalive.tick() => {
                    if last_stream_event.elapsed() > dead_stream_timeout {
                        Some(Err(anyhow::anyhow!(
                            "Provider stream event timeout after {} seconds",
                            last_stream_event.elapsed().as_secs()
                        )))
                    } else {
                        send_stream_keepalive_mpsc(event_tx);
                        continue;
                    }
                }
                event = next_event => event,
            };

            // A real event arrived — reset the dead-stream timer.
            last_stream_event = Instant::now();

            if activity_mark_last.elapsed() >= std::time::Duration::from_secs(2) {
                activity_mark_last = Instant::now();
                crate::session_metrics::record_activity(&self.session.id);
                // Refresh the health monitor's "agent_loop" timestamp at
                // the same cadence as the existing activity marker so a
                // hung stream is visible in the next health snapshot.
                crate::alphacode_app_core::health::heartbeat("agent_loop");
            }
            let Some(event) = event else {
                log_agent_provider_stream_lifecycle(
                    if saw_message_end {
                        logging::LogLevel::Info
                    } else {
                        logging::LogLevel::Warn
                    },
                    self,
                    "stream_eof",
                    api_start,
                    vec![
                        ("mode", "mpsc".to_string()),
                        ("saw_message_end", saw_message_end.to_string()),
                    ],
                );
                break;
            };
            let event = match event {
                Ok(event) => event,
                Err(e) => {
                    let err_str =
                        super::super::response_recovery::provider_error_text_for_recovery(&e);
                    if !provider_manages_tools
                        && !native_tool_started
                        && self.try_auto_compact_after_context_limit(&err_str)
                    {
                        log_agent_provider_stream_lifecycle(
                            logging::LogLevel::Warn,
                            self,
                            "stream_error_retry_after_compaction",
                            api_start,
                            vec![
                                ("mode", "mpsc".to_string()),
                                ("error", err_str.clone()),
                                (
                                    "context_limit_retries",
                                    ((*context_limit_retries) + 1).to_string(),
                                ),
                            ],
                        );
                        (*context_limit_retries) += 1;
                        if (*context_limit_retries) > Self::MAX_CONTEXT_LIMIT_RETRIES {
                            logging::warn(
                                "Context-limit compaction retry limit reached; giving up",
                            );
                            return Err(anyhow::anyhow!(
                                "Context limit exceeded after {} compaction retries",
                                Self::MAX_CONTEXT_LIMIT_RETRIES
                            ));
                        }
                        retry_after_compaction = true;
                        let _ = event_tx.send(ServerEvent::Compaction {
                            trigger: "auto_recovery".to_string(),
                            pre_tokens: None,
                            post_tokens: None,
                            tokens_saved: None,
                            duration_ms: None,
                            messages_dropped: None,
                            messages_compacted: None,
                            summary_chars: None,
                            active_messages: None,
                        });
                        break;
                    }
                    // Same auto-continue rule as the in-stream error arm
                    // below: a transport drop mid-response with partial
                    // content on the wire commits the partial first so the
                    // retry resumes instead of stalling the turn.
                    if Self::is_transient_provider_error(&err_str)
                        && (!text_content.is_empty()
                            || !reasoning_content.is_empty()
                            || !tool_calls.is_empty())
                    {
                        self.commit_partial_stream_for_continuation(
                            &mut text_content,
                            &mut reasoning_content,
                            &mut tool_calls,
                            &provider_name,
                            store_reasoning_content,
                        );
                    }
                    if !provider_manages_tools
                        && !native_tool_started
                        && text_content.is_empty()
                        && reasoning_content.is_empty()
                        && tool_calls.is_empty()
                        && let Some(delay) = self.maybe_continue_after_provider_error(
                            &err_str,
                            &mut (*provider_error_continuations),
                        )?
                    {
                        let _ = event_tx.send(ServerEvent::StatusDetail {
                                detail: format!(
                                    "Provider request interrupted. Continuing from saved context in {delay}s (attempt {provider_error_continuations})."
                                ),
                            });
                        if delay > 0 {
                            logging::info(&format!(
                                "Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})",
                                crate::alphacode_provider_core::retry::stream_max_attempts()
                            ));
                            self.wait_for_provider_retry_mpsc(delay, event_tx).await?;
                        } else if let Some(detail) = self.last_status_detail.clone() {
                            let _ = event_tx.send(ServerEvent::StatusDetail { detail });
                            let _ = event_tx.send(ServerEvent::ModelChanged {
                                id: 0,
                                model: self.provider.model(),
                                provider_name: Some(self.provider.display_name()),
                                error: None,
                            });
                        }
                        retry_after_provider_error = true;
                        break;
                    }
                    log_agent_provider_stream_lifecycle(
                        logging::LogLevel::Error,
                        self,
                        "stream_error",
                        api_start,
                        vec![("mode", "mpsc".to_string()), ("error", err_str.clone())],
                    );
                    self.commit_partial_stream_for_continuation(
                        &mut text_content,
                        &mut reasoning_content,
                        &mut tool_calls,
                        &provider_name,
                        store_reasoning_content,
                    );
                    self.persist_session_best_effort("failed provider stream");
                    return Err(super::super::response_recovery::annotate_final_turn_error(
                        e, &err_str,
                    ));
                }
            };

            match event {
                StreamEvent::ThinkingStart => {
                    // Reasoning tokens are counted in provider output usage even when
                    // `display.show_thinking` hides the text. Let remote clients start
                    // their TPS timer without forcing hidden reasoning into the transcript.
                    let _ = event_tx.send(ServerEvent::ConnectionPhase {
                        phase: crate::message::ConnectionPhase::Streaming.to_string(),
                    });
                }
                StreamEvent::ThinkingEnd => {}
                StreamEvent::ThinkingSignatureDelta(signature) => {
                    if store_reasoning_content {
                        reasoning_signature.push_str(&signature);
                    }
                }
                StreamEvent::ThinkingDelta(thinking_text) => {
                    // Always stream reasoning to clients. Whether to *render*
                    // it is a per-client presentation choice (the TUI keys off
                    // `display.reasoning_display`, the desktops off their own
                    // mode); gating it here would let one shared daemon config
                    // decide what every attached client is allowed to see.
                    if !thinking_text.is_empty() {
                        reasoning_open = true;
                        // Preserve the history copy before transferring this
                        // owned delta to the event queue.
                        reasoning_content.push_str(&thinking_text);
                        let _ = event_tx.send(ServerEvent::ReasoningDelta {
                            text: thinking_text,
                        });
                    } else if hidden_activity_last.elapsed() >= std::time::Duration::from_secs(5) {
                        // An empty delta carries provider activity but no
                        // event, so a long silent thinking phase would look
                        // identical to a dead connection and the client stall
                        // guard would cancel a healthy stream (issue #451).
                        hidden_activity_last = Instant::now();
                        send_stream_keepalive_mpsc(event_tx);
                    }
                }
                StreamEvent::ThinkingDone { duration_secs } => {
                    if reasoning_open {
                        reasoning_open = false;
                        let _ = event_tx.send(ServerEvent::ReasoningDone {
                            duration_secs: Some(duration_secs),
                        });
                    }
                }
                StreamEvent::TextDelta(text) => {
                    // Close any open reasoning region before real output so the
                    // answer renders as a normal paragraph rather than as reasoning.
                    if reasoning_open && !text.trim().is_empty() {
                        reasoning_open = false;
                        let _ = event_tx.send(ServerEvent::ReasoningDone {
                            duration_secs: None,
                        });
                    }
                    text_content.push_str(&text);
                    if inline_output_tap {
                        self.inline_tail.append_live(&text);
                        if inline_tap_last.elapsed() >= std::time::Duration::from_millis(200) {
                            inline_tap_last = Instant::now();
                            self.publish_inline_tail();
                        }
                    }
                    if !text_wrapped_detected {
                        // Scan only the new delta (plus a short overlap for
                        // markers straddling the boundary) instead of the
                        // whole accumulated response on every token.
                        if let Some(marker_idx) =
                            find_wrap_marker_incremental(&text_content, text.len())
                        {
                            text_wrapped_detected = true;
                            let clean_prefix = text_content[..marker_idx].trim_end().to_string();
                            let _ = event_tx.send(ServerEvent::TextReplace { text: clean_prefix });
                        } else {
                            // The delta is no longer needed after appending it to
                            // the accumulated response, so transfer ownership to
                            // the event queue instead of cloning every chunk.
                            let _ = event_tx.send(ServerEvent::TextDelta { text });
                        }
                    }
                }
                StreamEvent::ToolUseStart { id, name } => {
                    if reasoning_open {
                        reasoning_open = false;
                        let _ = event_tx.send(ServerEvent::ReasoningDone {
                            duration_secs: None,
                        });
                    }
                    let _ = event_tx.send(ServerEvent::ToolStart {
                        id: id.clone(),
                        name: name.clone(),
                    });
                    tool_id_to_name.insert(id.clone(), name.clone());
                    current_tool = Some(ToolCall {
                        id,
                        name,
                        input: serde_json::Value::Null,
                        intent: None,
                        thought_signature: None,
                    });
                    current_tool_input.clear();
                }
                StreamEvent::ToolInputDelta(delta) => {
                    current_tool_input.push_str(&delta);
                    let _ = event_tx.send(ServerEvent::ToolInput { delta });
                }
                StreamEvent::ToolUseEnd => {
                    if let Some(mut tool) = current_tool.take() {
                        tool.input = ToolCall::parse_streamed_input_to_object(&current_tool_input);
                        tool.refresh_intent_from_input();

                        let _ = event_tx.send(ServerEvent::ToolExec {
                            id: tool.id.clone(),
                            name: tool.name.clone(),
                        });

                        tool_calls.push(tool);
                        current_tool_input.clear();
                    }
                }
                StreamEvent::ToolUseSignature(signature) => {
                    // Attach Gemini 3 thought signature to the most recent
                    // tool call so it can be persisted and replayed.
                    if let Some(tool) = tool_calls.last_mut()
                        && !signature.is_empty()
                    {
                        tool.thought_signature = Some(signature);
                    }
                }
                StreamEvent::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let tool_name = tool_id_to_name
                        .get(&tool_use_id)
                        .cloned()
                        .unwrap_or_default();
                    let _ = event_tx.send(ServerEvent::ToolDone {
                        id: tool_use_id.clone(),
                        name: tool_name,
                        output: content.clone(),
                        error: if is_error {
                            Some("Tool error".to_string())
                        } else {
                            None
                        },
                        metadata: None,
                    });
                    sdk_tool_results.insert(tool_use_id, (content, is_error));
                }
                StreamEvent::GeneratedImage {
                    id,
                    path,
                    metadata_path,
                    output_format,
                    revised_prompt,
                } => {
                    let rendered_image =
                        crate::message::generated_image_rendered_image(&id, &path, &output_format);
                    if self.provider.supports_image_input() {
                        if let Some(blocks) = crate::message::generated_image_visual_context_blocks(
                            &path,
                            metadata_path.as_deref(),
                            &output_format,
                            revised_prompt.as_deref(),
                        ) {
                            generated_image_contexts.push(blocks);
                        } else {
                            crate::logging::warn(&format!(
                                "Generated image was not attached as visual context: {}",
                                path
                            ));
                        }
                    }
                    let _ = event_tx.send(ServerEvent::GeneratedImage {
                        id,
                        path,
                        metadata_path,
                        output_format,
                        revised_prompt,
                    });
                    if let Some(image) = rendered_image {
                        let _ = event_tx.send(ServerEvent::SidePaneImages {
                            session_id: self.session.id.clone(),
                            images: vec![image],
                        });
                    }
                }
                StreamEvent::TokenUsage {
                    input_tokens,
                    output_tokens,
                    cache_read_input_tokens,
                    cache_creation_input_tokens,
                } => {
                    if let Some(input) = input_tokens {
                        usage_input = Some(input);
                    }
                    if let Some(output) = output_tokens {
                        usage_output = Some(output);
                    }
                    if cache_read_input_tokens.is_some() {
                        usage_cache_read = cache_read_input_tokens;
                    }
                    if cache_creation_input_tokens.is_some() {
                        usage_cache_creation = cache_creation_input_tokens;
                    }
                    if let Some(input) = usage_input {
                        self.update_compaction_usage_from_stream(
                            input,
                            usage_cache_read,
                            usage_cache_creation,
                        );
                    }
                }
                StreamEvent::ConnectionType { connection } => {
                    crate::telemetry::record_connection_type(&connection);
                    self.last_connection_type = Some(connection.clone());
                    let _ = event_tx.send(ServerEvent::ConnectionType { connection });
                }
                StreamEvent::ConnectionPhase { phase } => {
                    let _ = event_tx.send(ServerEvent::ConnectionPhase {
                        phase: phase.to_string(),
                    });
                }
                StreamEvent::StatusDetail { detail } => {
                    self.last_status_detail = Some(detail.clone());
                    let _ = event_tx.send(ServerEvent::StatusDetail { detail });
                }
                StreamEvent::RetryRollback { attempt, max } => {
                    // A transient transport fault hit mid-stream after partial
                    // output was already emitted; the provider is replaying the
                    // request from the top. Discard everything accumulated for
                    // this attempt so the replay doesn't duplicate output, and
                    // tell the client to do the same.
                    logging::warn(&format!(
                        "Mid-stream retry rollback (attempt {}/{}): discarding partial output ({} text chars, {} tool calls)",
                        attempt,
                        max,
                        text_content.len(),
                        tool_calls.len(),
                    ));
                    log_agent_provider_stream_lifecycle(
                        logging::LogLevel::Warn,
                        self,
                        "retry_rollback",
                        api_start,
                        vec![
                            ("mode", "mpsc".to_string()),
                            ("attempt", attempt.to_string()),
                            ("max", max.to_string()),
                            ("text_chars", text_content.len().to_string()),
                            ("tool_calls", tool_calls.len().to_string()),
                        ],
                    );
                    text_content.clear();
                    if inline_output_tap {
                        // The provider replays from the top; drop the
                        // discarded partial from the live tail too.
                        self.inline_tail.clear_live();
                    }
                    text_wrapped_detected = false;
                    tool_calls.clear();
                    current_tool = None;
                    current_tool_input.clear();
                    tool_id_to_name.clear();
                    sdk_tool_results.clear();
                    generated_image_contexts.clear();
                    reasoning_content.clear();
                    reasoning_signature.clear();
                    reasoning_open = false;
                    openai_reasoning_items.clear();
                    openai_native_compaction = None;
                    saw_message_end = false;
                    stop_reason = None;
                    // Usage reported by the discarded attempt must not leak
                    // into the replay's accounting if the replay reports
                    // less (or nothing); same for the native-tool flag,
                    // which gates error recovery for the new attempt.
                    usage_input = None;
                    usage_output = None;
                    usage_cache_read = None;
                    usage_cache_creation = None;
                    native_tool_started = false;
                    let _ = event_tx.send(ServerEvent::RetryRollback { attempt, max });
                    let _ = event_tx.send(ServerEvent::ConnectionPhase {
                        phase: crate::message::ConnectionPhase::Retrying { attempt, max }
                            .to_string(),
                    });
                }
                StreamEvent::MessageEnd {
                    stop_reason: reason,
                } => {
                    saw_message_end = true;
                    if inline_output_tap {
                        // Fold the finished text into the rolling tail so
                        // it survives the next turn/continuation.
                        self.inline_tail.set_live(&text_content);
                        self.inline_tail.commit_live();
                    }
                    // Close any still-open reasoning region (e.g. a reasoning-only
                    // step) so the client flushes its live partial line.
                    if reasoning_open {
                        reasoning_open = false;
                        let _ = event_tx.send(ServerEvent::ReasoningDone {
                            duration_secs: None,
                        });
                    }
                    if reason.is_some() {
                        stop_reason = reason;
                    }
                    let _ = event_tx.send(ServerEvent::MessageEnd {
                        stop_reason: stop_reason.clone(),
                    });
                }
                StreamEvent::SessionId(sid) => {
                    self.provider_session_id = Some(sid.clone());
                    self.session.provider_session_id = Some(sid.clone());
                    let _ = event_tx.send(ServerEvent::SessionId { session_id: sid });
                }
                StreamEvent::OpenAIReasoning {
                    id,
                    summary,
                    encrypted_content,
                    status,
                } => {
                    if store_reasoning_content {
                        openai_reasoning_items.push(ContentBlock::OpenAIReasoning {
                            id,
                            summary,
                            encrypted_content,
                            status,
                        });
                    }
                }
                StreamEvent::Compaction {
                    openai_encrypted_content,
                    ..
                } => {
                    if let Some(encrypted_content) = openai_encrypted_content {
                        openai_native_compaction
                            .get_or_insert((encrypted_content, self.session.messages.len()));
                    }
                }
                StreamEvent::NativeToolCall {
                    request_id,
                    tool_name,
                    input,
                } => {
                    native_tool_started = true;
                    // Execute native tool and send result back to SDK bridge
                    let native_result = self
                        .execute_native_goal_tool(request_id, tool_name, input)
                        .await;
                    if let Some(sender) = self.provider.native_result_sender() {
                        let _ = sender.send(native_result).await;
                    }
                }
                StreamEvent::UpstreamProvider { provider } => {
                    self.last_upstream_provider = Some(provider.clone());
                    let _ = event_tx.send(ServerEvent::UpstreamProvider { provider });
                }
                StreamEvent::Error {
                    message,
                    retry_after_secs,
                } => {
                    if !provider_manages_tools
                        && !native_tool_started
                        && self.try_auto_compact_after_context_limit(&message)
                    {
                        log_agent_provider_stream_lifecycle(
                            logging::LogLevel::Warn,
                            self,
                            "stream_event_retry_after_compaction",
                            api_start,
                            vec![
                                ("mode", "mpsc".to_string()),
                                ("error", message.clone()),
                                (
                                    "context_limit_retries",
                                    ((*context_limit_retries) + 1).to_string(),
                                ),
                            ],
                        );
                        (*context_limit_retries) += 1;
                        if (*context_limit_retries) > Self::MAX_CONTEXT_LIMIT_RETRIES {
                            logging::warn(
                                "Context-limit compaction retry limit reached; giving up",
                            );
                            return Err(anyhow::anyhow!(
                                "Context limit exceeded after {} compaction retries",
                                Self::MAX_CONTEXT_LIMIT_RETRIES
                            ));
                        }
                        retry_after_compaction = true;
                        let _ = event_tx.send(ServerEvent::Compaction {
                            trigger: "auto_recovery".to_string(),
                            pre_tokens: None,
                            post_tokens: None,
                            tokens_saved: None,
                            duration_ms: None,
                            messages_dropped: None,
                            messages_compacted: None,
                            summary_chars: None,
                            active_messages: None,
                        });
                        break;
                    }
                    let recovery_error =
                        super::super::response_recovery::error_text_with_retry_after(
                            &message,
                            retry_after_secs,
                        );
                    // A mid-stream failure with partial content already
                    // on the wire (the free-gateway "could not complete the
                    // streamed response" case) used to stall the turn and
                    // wait for the user to type "continue" by hand. Commit
                    // the partial output first so the automatic retry
                    // resumes exactly where the stream died instead of
                    // restarting - or stalling.
                    if Self::is_transient_provider_error(&recovery_error)
                        && (!text_content.is_empty()
                            || !reasoning_content.is_empty()
                            || !tool_calls.is_empty())
                    {
                        self.commit_partial_stream_for_continuation(
                            &mut text_content,
                            &mut reasoning_content,
                            &mut tool_calls,
                            &provider_name,
                            store_reasoning_content,
                        );
                    }
                    if !provider_manages_tools
                        && !native_tool_started
                        && text_content.is_empty()
                        && reasoning_content.is_empty()
                        && tool_calls.is_empty()
                        && let Some(delay) = self.maybe_continue_after_provider_error(
                            &recovery_error,
                            &mut (*provider_error_continuations),
                        )?
                    {
                        let _ = event_tx.send(ServerEvent::StatusDetail {
                                detail: format!(
                                    "Provider request interrupted. Continuing from saved context in {delay}s (attempt {provider_error_continuations})."
                                ),
                            });
                        if delay > 0 {
                            logging::info(&format!(
                                "Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})",
                                crate::alphacode_provider_core::retry::stream_max_attempts()
                            ));
                            self.wait_for_provider_retry_mpsc(delay, event_tx).await?;
                        } else if let Some(detail) = self.last_status_detail.clone() {
                            let _ = event_tx.send(ServerEvent::StatusDetail { detail });
                            let _ = event_tx.send(ServerEvent::ModelChanged {
                                id: 0,
                                model: self.provider.model(),
                                provider_name: Some(self.provider.display_name()),
                                error: None,
                            });
                        }
                        retry_after_provider_error = true;
                        break;
                    }
                    log_agent_provider_stream_lifecycle(
                        logging::LogLevel::Error,
                        self,
                        "stream_event_error",
                        api_start,
                        vec![
                            ("mode", "mpsc".to_string()),
                            ("error", message.clone()),
                            (
                                "retry_after_secs",
                                retry_after_secs
                                    .map(|seconds| seconds.to_string())
                                    .unwrap_or_else(|| "none".to_string()),
                            ),
                        ],
                    );
                    self.commit_partial_stream_for_continuation(
                        &mut text_content,
                        &mut reasoning_content,
                        &mut tool_calls,
                        &provider_name,
                        store_reasoning_content,
                    );
                    self.persist_session_best_effort("failed provider stream");
                    return Err(StreamError::new(message, retry_after_secs).into());
                }
            }
        }

        Ok(ReadStreamOutput {
            text_content,
            tool_calls,
            generated_image_contexts,
            usage_input,
            usage_output,
            usage_cache_read,
            usage_cache_creation,
            saw_message_end,
            stop_reason,
            sdk_tool_results,
            provider_name,
            store_reasoning_content,
            reasoning_content,
            reasoning_signature,
            openai_reasoning_items,
            openai_native_compaction,
            retry_after_compaction,
            retry_after_provider_error,
            inline_output_tap,
            tool_id_to_name,
        })
    }
}
