//! Provider stream consumption and recovery state.
use super::*;
// Explicit aliases (not the glob from `super::*`) so the prelude's `println!`/
// `eprintln!` do not make these macro calls ambiguous.
use crate::{terminal_eprintln as eprintln, terminal_print as print, terminal_println as println};

pub(super) struct ReadStreamContext<'a> {
    pub(super) api_start: Instant,
    pub(super) trace: bool,
    pub(super) provider_manages_tools: bool,
    pub(super) context_limit_retries: &'a mut u32,
    pub(super) provider_error_continuations: &'a mut u32,
    pub(super) print_output: bool,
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
    pub(super) pending_terminal_text: String,
    pub(super) last_terminal_flush: Instant,
}

impl Agent {
    pub(super) async fn read_headless_stream(
        &mut self,
        mut stream: crate::alphacode_provider_core::EventStream,
        context: ReadStreamContext<'_>,
    ) -> Result<ReadStreamOutput> {
        let ReadStreamContext {
            api_start,
            trace,
            provider_manages_tools,
            context_limit_retries,
            provider_error_continuations,
            print_output,
        } = context;
        let mut text_content = String::new();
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
        let mut _thinking_start: Option<Instant> = None;
        let provider_name = self.provider.name().to_string();
        let store_reasoning_content =
            crate::provider::stores_reasoning_content_for_context(&provider_name);
        let mut reasoning_content = String::new();
        let mut reasoning_signature = String::new();
        let mut openai_reasoning_items: Vec<ContentBlock> = Vec::new();
        // Track tool results from provider (already executed by Claude Code CLI)
        let mut sdk_tool_results: std::collections::HashMap<String, (String, bool)> =
            std::collections::HashMap::new();
        let mut openai_native_compaction: Option<(String, usize)> = None;

        let mut retry_after_compaction = false;
        let mut retry_after_provider_error = false;
        let dead_stream_timeout =
            crate::alphacode_provider_core::transport::stream_event_watchdog_timeout();
        let mut last_stream_event = Instant::now();
        let mut activity_mark_last = Instant::now();
        let mut keepalive = stream_keepalive_ticker();
        let mut pending_terminal_text = String::new();
        let mut last_terminal_flush = Instant::now();
        loop {
            let next_event = std::pin::pin!(stream.next());
            let event = tokio::select! {
                biased;
                _ = self.graceful_shutdown.notified() => break,
                _ = keepalive.tick() => {
                    if print_output
                        && !pending_terminal_text.is_empty()
                        && last_terminal_flush.elapsed() >= STREAM_OUTPUT_FLUSH_INTERVAL
                    {
                        flush_stream_output(
                            &mut pending_terminal_text,
                            &mut last_terminal_flush,
                        )?;
                    }
                    if last_stream_event.elapsed() > dead_stream_timeout {
                        Some(Err(anyhow::anyhow!(
                            "Provider stream event timeout after {} seconds",
                            last_stream_event.elapsed().as_secs()
                        )))
                    } else {
                        continue;
                    }
                }
                event = next_event => event,
            };
            let Some(event) = event else { break };
            last_stream_event = Instant::now();
            // Mirror the mpsc path: streamed events are activity, so the
            // run supervisor can tell a live headless turn from a stalled
            // one. Throttled; keepalive ticks above do not mark.
            if activity_mark_last.elapsed() >= std::time::Duration::from_secs(2) {
                activity_mark_last = Instant::now();
                crate::session_metrics::record_activity(&self.session.id);
                crate::alphacode_app_core::health::heartbeat("agent_loop");
            }
            let event = match event {
                Ok(event) => event,
                Err(e) => {
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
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
                                ("mode", "blocking".to_string()),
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
                        if delay > 0 {
                            logging::info(&format!(
                                "Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})",
                                crate::alphacode_provider_core::retry::stream_max_attempts()
                            ));
                            tokio::select! {
                                biased;
                                _ = self.graceful_shutdown.notified() => return Err(super::super::TurnInterrupted.into()),
                                _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                            }
                        }
                        retry_after_provider_error = true;
                        break;
                    }
                    log_agent_provider_stream_lifecycle(
                        logging::LogLevel::Error,
                        self,
                        "stream_error",
                        api_start,
                        vec![("mode", "blocking".to_string()), ("error", err_str)],
                    );
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
                    self.commit_partial_stream_for_continuation(
                        &mut text_content,
                        &mut reasoning_content,
                        &mut tool_calls,
                        &provider_name,
                        store_reasoning_content,
                    );
                    self.persist_session_best_effort("failed provider stream");
                    let err_text =
                        super::super::response_recovery::provider_error_text_for_recovery(&e);
                    return Err(super::super::response_recovery::annotate_final_turn_error(
                        e, &err_text,
                    ));
                }
            };

            match event {
                StreamEvent::ThinkingStart => {
                    // Track start but don't print - wait for ThinkingDone
                    _thinking_start = Some(Instant::now());
                }
                StreamEvent::ThinkingDelta(thinking_text) => {
                    // Display reasoning content only if enabled
                    if print_output && crate::config::config().display.show_thinking {
                        crate::terminal_println!("💭 {}", thinking_text);
                    }
                    // Always capture reasoning text so it can be persisted as a
                    // history-only trace, regardless of provider replay support.
                    reasoning_content.push_str(&thinking_text);
                }
                StreamEvent::ThinkingSignatureDelta(signature) => {
                    if store_reasoning_content {
                        reasoning_signature.push_str(&signature);
                    }
                }
                StreamEvent::ThinkingEnd => {
                    // Don't print here - ThinkingDone has accurate timing
                    _thinking_start = None;
                }
                StreamEvent::ThinkingDone { duration_secs } => {
                    // Bridge provides accurate wall-clock timing
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                        println!("Thought for {:.1}s\n", duration_secs);
                    }
                }
                StreamEvent::TextDelta(text) => {
                    if print_output {
                        pending_terminal_text.push_str(&text);
                        if pending_terminal_text.len() >= STREAM_OUTPUT_FLUSH_BYTES
                            || text.contains('\n')
                            || last_terminal_flush.elapsed() >= STREAM_OUTPUT_FLUSH_INTERVAL
                        {
                            flush_stream_output(
                                &mut pending_terminal_text,
                                &mut last_terminal_flush,
                            )?;
                        }
                    }
                    text_content.push_str(&text);
                }
                StreamEvent::ToolUseStart { id, name } => {
                    if trace {
                        eprintln!("\n[trace] tool_use_start name={} id={}", name, id);
                    }
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                        print!("\n[{}] ", name);
                        io::stdout().flush()?;
                    }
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
                }
                StreamEvent::ToolUseEnd => {
                    if let Some(mut tool) = current_tool.take() {
                        // Parse the accumulated JSON
                        let tool_input =
                            ToolCall::parse_streamed_input_to_object(&current_tool_input);
                        tool.input = tool_input.clone();
                        tool.intent = ToolCall::intent_from_input(&tool_input);

                        if trace {
                            if current_tool_input.trim().is_empty() {
                                eprintln!("[trace] tool_input {} (empty)", tool.name);
                            } else if tool_input == serde_json::Value::Null {
                                eprintln!(
                                    "[trace] tool_input {} (raw) {}",
                                    tool.name, current_tool_input
                                );
                            } else {
                                let pretty = serde_json::to_string_pretty(&tool_input)
                                    .unwrap_or_else(|_| tool_input.to_string());
                                eprintln!("[trace] tool_input {} {}", tool.name, pretty);
                            }
                        }

                        if print_output {
                            // Show brief tool info
                            print_tool_summary(&tool);
                        }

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
                    // SDK already executed this tool, store the result
                    if trace {
                        eprintln!(
                            "[trace] sdk_tool_result id={} is_error={} content_len={}",
                            tool_use_id,
                            is_error,
                            content.len()
                        );
                    }
                    sdk_tool_results.insert(tool_use_id, (content, is_error));
                }
                StreamEvent::GeneratedImage {
                    id,
                    path,
                    metadata_path,
                    output_format,
                    revised_prompt,
                } => {
                    if trace {
                        eprintln!(
                            "[trace] generated_image id={} format={} path={} metadata={}",
                            id,
                            output_format,
                            path,
                            metadata_path.as_deref().unwrap_or("none")
                        );
                    }
                    if print_output {
                        let summary = crate::message::generated_image_summary(
                            &path,
                            metadata_path.as_deref(),
                            &output_format,
                            revised_prompt.as_deref(),
                        );
                        eprintln!(
                            "\n[{}] {}",
                            crate::message::GENERATED_IMAGE_TOOL_NAME,
                            summary
                        );
                    }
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
                    if trace {
                        eprintln!(
                            "[trace] token_usage input={} output={} cache_read={} cache_write={}",
                            usage_input.unwrap_or(0),
                            usage_output.unwrap_or(0),
                            usage_cache_read.unwrap_or(0),
                            usage_cache_creation.unwrap_or(0)
                        );
                    }
                }
                StreamEvent::ConnectionType { connection } => {
                    if trace {
                        eprintln!("[trace] connection_type={}", connection);
                    }
                    crate::telemetry::record_connection_type(&connection);
                    self.last_connection_type = Some(connection);
                }
                StreamEvent::ConnectionPhase { phase } => {
                    if trace {
                        eprintln!("[trace] connection_phase={}", phase);
                    }
                }
                StreamEvent::StatusDetail { detail } => {
                    if trace {
                        eprintln!("[trace] status_detail={}", detail);
                    }
                    self.last_status_detail = Some(detail);
                }
                StreamEvent::RetryRollback { attempt, max } => {
                    // Transient transport fault mid-stream; the provider is
                    // replaying the request. Discard this attempt's partial
                    // output so the replay doesn't duplicate it in history.
                    logging::warn(&format!(
                        "Mid-stream retry rollback (attempt {}/{}): discarding partial output ({} text chars, {} tool calls)",
                        attempt,
                        max,
                        text_content.len(),
                        tool_calls.len(),
                    ));
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
                    if print_output && !text_content.is_empty() {
                        // Already-printed text can't be unprinted on a plain
                        // stdout stream; mark the discontinuity instead.
                        println!("\n[connection interrupted, retrying response from the top]");
                        io::stdout().flush()?;
                    }
                    text_content.clear();
                    tool_calls.clear();
                    current_tool = None;
                    current_tool_input.clear();
                    sdk_tool_results.clear();
                    generated_image_contexts.clear();
                    reasoning_content.clear();
                    reasoning_signature.clear();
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
                }
                StreamEvent::MessageEnd {
                    stop_reason: reason,
                } => {
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
                    saw_message_end = true;
                    if reason.is_some() {
                        stop_reason = reason;
                    }
                }
                StreamEvent::SessionId(sid) => {
                    if trace {
                        eprintln!("[trace] session_id {}", sid);
                    }
                    self.provider_session_id = Some(sid.clone());
                    self.session.provider_session_id = Some(sid);
                }
                StreamEvent::UpstreamProvider { provider } => {
                    // Log upstream provider for local trace output
                    if trace {
                        eprintln!("[trace] upstream_provider={}", provider);
                    }
                    self.last_upstream_provider = Some(provider);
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
                    trigger,
                    pre_tokens,
                    openai_encrypted_content,
                } => {
                    if let Some(encrypted_content) = openai_encrypted_content {
                        openai_native_compaction
                            .get_or_insert((encrypted_content, self.session.messages.len()));
                    }
                    if print_output {
                        let tokens_str = pre_tokens
                            .map(|t| format!(" ({} tokens)", t))
                            .unwrap_or_default();
                        crate::terminal_println!(
                            "📦 Context compacted ({}){}",
                            trigger,
                            tokens_str
                        );
                    }
                }
                StreamEvent::NativeToolCall {
                    request_id,
                    tool_name,
                    input,
                } => {
                    native_tool_started = true;
                    // Execute native tool and send result back to SDK bridge
                    if trace {
                        eprintln!(
                            "[trace] native_tool_call request_id={} tool={}",
                            request_id, tool_name
                        );
                    }
                    let native_result = self
                        .execute_native_goal_tool(request_id, tool_name, input)
                        .await;
                    if let Some(sender) = self.provider.native_result_sender() {
                        let _ = sender.send(native_result).await;
                    }
                }
                StreamEvent::Error {
                    message,
                    retry_after_secs,
                } => {
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
                    if trace {
                        eprintln!("[trace] stream_error {}", message);
                    }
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
                                ("mode", "blocking".to_string()),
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
                        break;
                    }
                    let recovery_error =
                        super::super::response_recovery::error_text_with_retry_after(
                            &message,
                            retry_after_secs,
                        );
                    // Mid-stream failure with partial content already on
                    // the wire (the free-gateway "could not complete the
                    // streamed response" case): commit the partial output
                    // first so the automatic retry resumes exactly where
                    // the stream died instead of stalling the turn.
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
                        if delay > 0 {
                            logging::info(&format!(
                                "Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})",
                                crate::alphacode_provider_core::retry::stream_max_attempts()
                            ));
                            tokio::select! {
                                biased;
                                _ = self.graceful_shutdown.notified() => return Err(super::super::TurnInterrupted.into()),
                                _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                            }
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
                            ("mode", "blocking".to_string()),
                            ("error", message.clone()),
                            (
                                "retry_after_secs",
                                retry_after_secs
                                    .map(|seconds| seconds.to_string())
                                    .unwrap_or_else(|| "none".to_string()),
                            ),
                        ],
                    );
                    if print_output {
                        flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
                    }
                    self.commit_partial_stream_for_continuation(
                        &mut text_content,
                        &mut reasoning_content,
                        &mut tool_calls,
                        &provider_name,
                        store_reasoning_content,
                    );
                    self.persist_session_best_effort("failed provider stream");
                    let stream_error: anyhow::Error =
                        StreamError::new(message, retry_after_secs).into();
                    let err_text =
                        super::super::response_recovery::provider_error_text_for_recovery(
                            &stream_error,
                        );
                    return Err(super::super::response_recovery::annotate_final_turn_error(
                        stream_error,
                        &err_text,
                    ));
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
            pending_terminal_text,
            last_terminal_flush,
        })
    }
}
