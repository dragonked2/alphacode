use super::streamed_tool_results::StreamedToolOutcome;
use super::*;

/// Largest byte index `<= index` that is a UTF-8 char boundary in `text`.
/// Equivalent to the unstable `str::floor_char_boundary`, reimplemented so the
/// incremental marker scan can clamp its scan-window start onto a valid
/// boundary without re-scanning the whole accumulated response.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    let mut boundary = index;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}

/// The wrapped-tool-call markers emitted by some models inside plain text.
const WRAP_TOOL_MARKERS: [&str; 2] = ["to=functions.", "+#+#"];

/// Find the first wrapped-tool-call marker in `accumulated`, scanning only the
/// newly appended `delta` plus a short overlap from the previous tail (so a
/// marker straddling the append boundary is still found).
///
/// This avoids re-scanning the entire accumulated response on every streamed
/// delta, which was O(response) per token and O(response^2) over a full answer.
fn find_wrap_marker_incremental(accumulated: &str, appended_len: usize) -> Option<usize> {
    let max_marker_len = WRAP_TOOL_MARKERS
        .iter()
        .map(|marker| marker.len())
        .max()
        .unwrap_or(0);
    let scan_start = accumulated
        .len()
        .saturating_sub(appended_len + max_marker_len.saturating_sub(1));
    let scan_start = floor_char_boundary(accumulated, scan_start);
    let window = &accumulated[scan_start..];
    WRAP_TOOL_MARKERS
        .iter()
        .filter_map(|marker| window.find(marker))
        .min()
        .map(|rel_idx| scan_start + rel_idx)
}

fn reload_interrupted_tool_result(tc: &ToolCall, elapsed_secs: f64) -> (String, bool) {
    if tc.name == "selfdev" {
        return ("Reload initiated. Process restarting...".to_string(), false);
    }

    let action = tc
        .input
        .get("action")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let is_wait_like = (tc.name == "bg" && action == "wait")
        || (tc.name == "swarm" && matches!(action, "await_members" | "run_plan"));

    if is_wait_like {
        let input = serde_json::to_string(&tc.input).unwrap_or_else(|_| "{}".to_string());
        return (
            format!(
                "[Tool '{}' wait interrupted by server reload after {:.1}s. The underlying operation may still be running. Resume the wait by rerunning the same tool call with input: {}]",
                tc.name, elapsed_secs, input
            ),
            false,
        );
    }

    (
        format!(
            "[Tool '{}' interrupted by server reload after {:.1}s]",
            tc.name, elapsed_secs
        ),
        true,
    )
}

impl Agent {
    pub(super) async fn run_turn_streaming_mpsc(
        &mut self,
        event_tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        let result = crate::alphacode_provider_core::request_audit::scope(
            self.session.id.clone(),
            self.run_turn_streaming_mpsc_audited(event_tx),
        )
        .await;
        if self.is_graceful_shutdown() {
            return Err(super::TurnInterrupted.into());
        }
        result
    }

    async fn run_turn_streaming_mpsc_audited(
        &mut self,
        event_tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        self.set_log_context();
        // Reset the advisory checkpoint counters for this turn.
        self.initialize_goal_contract();
        self.budget_enforcer
            .begin_turn(self.goal_contract.as_ref().map(|c| c.phase));
        // Mark this session as actively streaming for presence UIs (e.g. the
        // macOS menu bar indicator). Cleared automatically on every exit path.
        let _streaming_guard = crate::session::StreamingGuard::new(self.session.id.clone());
        // Health monitor: the agent loop is the heartbeat's owner, so it
        // must refresh the subsystem timestamp whenever a turn starts. This
        // is one atomic store per turn (the streaming loop also touches
        // it on every event via `health::heartbeat("agent_loop")`).
        crate::alphacode_app_core::health::heartbeat("agent_loop");
        // Register this turn's cancel signal in the process-global registry so
        // a cancel routed through *any* control handle for this session (even a
        // stale one built for a different agent object, e.g. after a
        // reattach/reload) aborts this in-flight stream immediately (issue #428).
        let _turn_cancel_guard = crate::turn_cancel_registry::register_active_turn(
            &self.session.id,
            self.graceful_shutdown.clone(),
        );
        let trace = trace_enabled();
        let mut context_limit_retries = 0u32;
        let mut incomplete_continuations = 0u32;
        let mut empty_post_tool_continuations = 0u32;
        let mut announced_tool_continuations = 0u32;
        let mut deferred_work_continuations = 0u32;
        let mut security_report_corrections = 0u32;
        // Counter for retries scheduled after a transient provider / transport
        // error (5xx, 429 with rate-limit words, network EOF, ...). Bounded
        // by Agent::MAX_PROVIDER_ERROR_CONTINUATION_ATTEMPTS so a permanently
        // broken provider cannot keep an autonomous session running forever.
        let mut provider_error_continuations = 0u32;
        let mut memory_context_queued = false;
        // Cache static system prompt and tool definitions across turn-loop
        // iterations. Within a single user turn, the model receives tool results
        // and decides the next action — the system prompt and tool list never
        // change. Rebuilding them on every iteration wastes CPU and produces
        // identical bytes that the provider's KV cache already ignores.
        let mut node_stack_observed = false;
        let mut cached_static_prompt: Option<(
            std::sync::Arc<crate::prompt::SplitSystemPrompt>,
            crate::prompt::PromptTier,
        )> = None;
        let mut cached_tools: Option<Arc<Vec<ToolDefinition>>> = None;
        let open_mission = self.open_mission();
        let mut ctf_continuations = std::collections::HashSet::new();
        let mut iteration_count: u32 = 0;
        let mut last_save_time = Instant::now();
        'turn: loop {
            iteration_count += 1;
            // Periodic session auto-save: persist every N tool iterations and
            // at most every AUTO_SAVE_INTERVAL_SECS otherwise, mirroring the
            // terminal loop — a crash during a long streaming turn loses at
            // most N tool results instead of the entire turn (critical for
            // sessions running for hours or days).
            if iteration_count > 1 && iteration_count.is_multiple_of(Self::AUTO_SAVE_INTERVAL) {
                self.persist_session_best_effort("periodic auto-save");
                last_save_time = Instant::now();
            } else if last_save_time.elapsed() >= Duration::from_secs(Self::AUTO_SAVE_INTERVAL_SECS)
            {
                self.persist_session_best_effort("time-based auto-save");
                last_save_time = Instant::now();
            }
            // Proactive compaction: check context usage before each API
            // call. Above the threshold, compact early so the turn cannot
            // hit the hard context limit mid-work (long autonomous sessions
            // run entirely through this streaming path).
            if self.provider.uses_alphacode_compaction() && iteration_count > 1 {
                self.maybe_proactive_compact();
            }
            let repaired = self.repair_missing_tool_outputs();
            if repaired > 0 {
                logging::warn(&format!(
                    "Recovered {} missing tool output(s) before API call",
                    repaired
                ));
            }
            let (messages, compaction_event) = self.messages_for_provider().await;
            if let Some(event) = compaction_event {
                // Reset cache tracker and tool lock on compaction since the message history changes
                self.cache_tracker.reset();
                self.locked_tools = None;
                // Compaction changes the message history, so invalidate cached prompt/tools
                cached_static_prompt = None;
                cached_tools = None;
                logging::info(&format!(
                    "Context compacted ({}{})",
                    event.trigger,
                    event
                        .pre_tokens
                        .map(|t| format!(" {} tokens", t))
                        .unwrap_or_default()
                ));
                let _ = event_tx.send(ServerEvent::Compaction {
                    trigger: event.trigger.clone(),
                    pre_tokens: event.pre_tokens,
                    post_tokens: event.post_tokens,
                    tokens_saved: event.tokens_saved,
                    duration_ms: event.duration_ms,
                    messages_dropped: None,
                    messages_compacted: event.messages_compacted,
                    summary_chars: event.summary_chars,
                    active_messages: event.active_messages,
                });
            }

            // Tool discovery or MCP changes invalidate the agent snapshot.
            // Drop the per-turn copy as well so the next request sees it.
            if self.locked_tools.is_none() {
                cached_tools = None;
            }
            if !node_stack_observed && super::prompting::observed_node_stack(&self.session.messages)
            {
                node_stack_observed = true;
                cached_static_prompt = None;
                cached_tools = None;
            }
            if cached_tools.is_none() {
                let definitions = self.tool_definitions().await;
                let task =
                    super::prompting::latest_task_text(&self.session.messages).unwrap_or_default();
                let mut selected = if self.uses_compact_context() {
                    let query = super::prompting::adaptive_tool_query(&task, node_stack_observed);
                    Arc::new(
                        super::turn_execution::context_adaptive_tools_with_promotions(
                            &definitions,
                            &query,
                            self.provider.context_window(),
                            &crate::tool::tool_help::promoted_tools(&self.session.id),
                        ),
                    )
                } else {
                    definitions
                };
                self.include_task_browser(&mut selected, &task).await;
                cached_tools = Some(selected);
            }
            let capability_names = self.session_capability_names().await;
            // Drop removed or newly restricted tools even while schemas are locked.
            if let Some(cached) = cached_tools.as_mut() {
                super::turn_execution::retain_available_tool_definitions(cached, &capability_names);
            }
            // `cached_tools` is always populated by the block above; the
            // empty fallback replaces a panic with a tool-less iteration
            // if that invariant is ever broken (W-18).
            let tools: &[ToolDefinition] = match cached_tools.as_deref() {
                Some(tools) => tools,
                None => &[],
            };
            let messages: std::sync::Arc<[Message]> = messages.into();
            // Non-blocking memory: uses pending result from last turn, spawns check for next turn
            let memory_pending =
                self.build_memory_prompt_nonblocking_shared(&messages, &mut memory_context_queued);
            // Tier-aware: trivial greetings get the sub-1 KB identity prompt
            // instead of the full task prompt, and a short-circuited reply
            // avoids the API round-trip entirely.
            // Reuse cached static prompt within a turn (it doesn't change between iterations)
            let (split_prompt, prompt_tier) = if let Some(ref cached) = cached_static_prompt {
                (std::sync::Arc::clone(&cached.0), cached.1)
            } else {
                let (sp, tier) = self.build_system_prompt_split(None, None, node_stack_observed);
                let sp = std::sync::Arc::new(sp);
                cached_static_prompt = Some((std::sync::Arc::clone(&sp), tier));
                (sp, tier)
            };
            let capability_brief = crate::tool::capabilities::request_brief(
                &capability_names,
                tools,
                self.uses_compact_context(),
                self.provider.handles_tools_internally(),
            );
            let request_dynamic_prompt =
                format!("{}{}", split_prompt.dynamic_part, capability_brief);
            self.log_prompt_prefix_accounting(
                &split_prompt,
                tools,
                prompt_tier,
                &messages,
                &capability_brief,
            );

            // Check for client-side cache violations before memory injection.
            // Memory is an ephemeral suffix that changes each turn; tracking it would cause
            // false-positive violations every turn (prior turn's memory ≠ current history prefix).
            self.record_client_cache_request(&messages);

            // `messages` now owns the provider-facing request snapshot. Do not
            // retain the session's second, derived copy for the entire network
            // wait and response stream.
            self.session.release_provider_messages_cache();

            let mut ephemeral_signature_messages = Vec::new();

            // Inject memory as a user message at the end (preserves cache prefix).
            // Only allocate the messages_with_memory Vec when memory is present;
            // otherwise use the Arc directly to avoid cloning every message.
            let mut messages_with_memory_buf: Option<Vec<Message>> = None;
            let mut cache_signature_messages: Option<Vec<Message>> = None;
            if let Some(memory) = memory_pending.as_ref() {
                let memory_count = memory.count.max(1);
                let computed_age_ms = memory.computed_at.elapsed().as_millis() as u64;
                crate::memory::record_injected_prompt(
                    &memory.prompt,
                    memory_count,
                    computed_age_ms,
                );
                self.record_memory_injection_in_session(memory);
                let _ = event_tx.send(ServerEvent::MemoryInjected {
                    count: memory_count,
                    prompt: memory.prompt.clone(),
                    display_prompt: memory.display_prompt.clone(),
                    prompt_chars: memory.prompt.chars().count(),
                    computed_age_ms,
                });
                let mut msgs = messages.iter().cloned().collect::<Vec<Message>>();
                let (memory_msg, persisted) = self.prepare_memory_injection_message(memory);
                if !persisted {
                    ephemeral_signature_messages.push(memory_msg.clone());
                } else {
                    // Build cache_signature_messages only when we have a persisted
                    // memory msg to append; this defers the timestamp clone to the
                    // one path that actually needs it.
                    let mut csig = if crate::config::config().features.message_timestamps {
                        Message::with_timestamps(&messages)
                    } else {
                        messages.iter().cloned().collect()
                    };
                    csig.push(memory_msg.clone());
                    cache_signature_messages = Some(csig);
                }
                msgs.push(memory_msg);
                messages_with_memory_buf = Some(msgs);
            }
            let messages_with_memory: &[Message] =
                messages_with_memory_buf.as_deref().unwrap_or(&messages);

            crate::logging::info_throttled_with("api_call_starting", || {
                format!(
                    "API call starting: {} messages, {} tools",
                    messages_with_memory.len(),
                    tools.len()
                )
            });
            let api_start = Instant::now();

            let stamped = crate::config::config()
                .features
                .message_timestamps
                .then(|| Message::with_timestamps(messages_with_memory));
            let send_messages = stamped.as_deref().unwrap_or(messages_with_memory);
            let prompt_has_recent_tool_result = Self::messages_end_with_tool_result(send_messages);
            let provider = Arc::clone(&self.provider);
            // Capture the model id the request was issued with. A provider may
            // transparently switch models mid-request (e.g. Anthropic's retired
            // `claude-fable-5` falls back to `claude-opus-4-8`). When that
            // happens the provider mutates its own model state, but the session
            // and clients still believe they are on the originally requested
            // model. Compare against this after the stream so we can emit a
            // `ModelChanged` and resync the UI/context-limit.
            let model_at_request_start = provider.model().to_string();
            let resume_session_id = self.provider_session_id.clone();
            self.last_status_detail = None;
            // Build cache_signature_messages on-demand for the telemetry event.
            // When no memory was injected and timestamps are off, the original
            // messages slice suffices — no extra allocation.
            let _ = event_tx.send({
                let csig_ref = cache_signature_messages.as_deref().unwrap_or(&messages);
                kv_cache_request_event(
                    csig_ref,
                    tools,
                    &split_prompt.static_part,
                    &ephemeral_signature_messages,
                )
            });
            // These vectors are only needed to build the cache telemetry event.
            // Explicitly release their deeply cloned transcript strings before
            // waiting for the provider stream.
            drop(cache_signature_messages);
            drop(ephemeral_signature_messages);
            let mut keepalive = stream_keepalive_ticker();
            let stream = {
                let mut complete_future = std::pin::pin!(provider.complete_split(
                    send_messages,
                    tools,
                    &split_prompt.static_part,
                    &request_dynamic_prompt,
                    resume_session_id.as_deref(),
                ));
                loop {
                    tokio::select! {
                        _ = keepalive.tick() => {
                            send_stream_keepalive_mpsc(&event_tx);
                        }
                        _ = self.graceful_shutdown.notified() => {
                            logging::info(
                                "Graceful shutdown/cancel before API stream opened - stopping turn",
                            );
                            return Ok(());
                        }
                        result = &mut complete_future => {
                            match result {
                                Ok(stream) => break stream,
                                Err(e) => {
                                    let err_text = super::response_recovery::provider_error_text_for_recovery(&e);
                                    // No stream opened. Retry eligible transient
                                    // failures without changing the conversation.
                                    if let Some(delay) = self.maybe_continue_after_provider_error(
                                        &err_text,
                                        &mut provider_error_continuations,
                                    )? {
                                        if delay > 0 {
                                            logging::info(&format!("Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})", Self::MAX_PROVIDER_ERROR_CONTINUATION_ATTEMPTS));
                                            tokio::select! {
                                    _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                                }
                                        }
                                        // A zero delay means free-pool rotation
                                        // already switched models. Resync the
                                        // header, picker, and context budget so
                                        // no client keeps showing the model that
                                        // just failed.
                                        if delay == 0
                                            && let Some(detail) = self.last_status_detail.clone()
                                        {
                                            let _ = event_tx.send(ServerEvent::StatusDetail { detail });
                                            let _ = event_tx.send(ServerEvent::ModelChanged {
                                                id: 0,
                                                model: self.provider.model(),
                                                provider_name: Some(self.provider.display_name()),
                                                error: None,
                                            });
                                        }
                                        continue 'turn;
                                    }
                                    if self.try_auto_compact_after_context_limit(&err_text) {
                                        context_limit_retries += 1;
                                        if context_limit_retries > Self::MAX_CONTEXT_LIMIT_RETRIES {
                                            logging::warn(
                                                "Context-limit compaction retry limit reached; giving up",
                                            );
                                            return Err(anyhow::anyhow!(
                                                "Context limit exceeded after {} compaction retries",
                                                Self::MAX_CONTEXT_LIMIT_RETRIES
                                            ));
                                        }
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
                                        continue 'turn;
                                    }
                                    return Err(super::response_recovery::annotate_final_turn_error(
                                        e,
                                        &err_text,
                                    ));
                                }
                            }
                        }
                    }
                }
            };

            let provider_manages_tools = self.provider.handles_tools_internally();
            let mut stream = crate::alphacode_provider_core::turn_stream::guard_stream(
                stream,
                provider_manages_tools,
            );

            // `complete_split` has consumed the request and returned an owned
            // response stream. Keeping these full transcript snapshots alive
            // while tokens arrive needlessly multiplies active-session memory.
            drop(stamped);
            drop(messages_with_memory_buf);
            drop(memory_pending);
            drop(messages);
            drop(split_prompt);

            logging::info(&format!(
                "API stream opened in {:.2}s",
                api_start.elapsed().as_secs_f64()
            ));
            log_agent_provider_stream_lifecycle(
                logging::LogLevel::Info,
                self,
                "stream_opened",
                api_start,
                vec![("mode", "mpsc".to_string())],
            );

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
                            send_stream_keepalive_mpsc(&event_tx);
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
                            super::response_recovery::provider_error_text_for_recovery(&e);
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
                                        (context_limit_retries + 1).to_string(),
                                    ),
                                ],
                            );
                            context_limit_retries += 1;
                            if context_limit_retries > Self::MAX_CONTEXT_LIMIT_RETRIES {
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
                                &mut provider_error_continuations,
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
                                    Self::MAX_PROVIDER_ERROR_CONTINUATION_ATTEMPTS
                                ));
                                tokio::select! {
                                    _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                                }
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
                        return Err(super::response_recovery::annotate_final_turn_error(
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
                            let _ = event_tx.send(ServerEvent::ReasoningDelta {
                                text: thinking_text.clone(),
                            });
                        } else if hidden_activity_last.elapsed()
                            >= std::time::Duration::from_secs(5)
                        {
                            // An empty delta carries provider activity but no
                            // event, so a long silent thinking phase would look
                            // identical to a dead connection and the client stall
                            // guard would cancel a healthy stream (issue #451).
                            hidden_activity_last = Instant::now();
                            send_stream_keepalive_mpsc(&event_tx);
                        }
                        // Always capture reasoning text so it can be persisted as a
                        // history-only trace, regardless of provider replay support.
                        reasoning_content.push_str(&thinking_text);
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
                            self.inline_tail.set_live(&text_content);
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
                                let clean_prefix =
                                    text_content[..marker_idx].trim_end().to_string();
                                let _ =
                                    event_tx.send(ServerEvent::TextReplace { text: clean_prefix });
                            } else {
                                let _ =
                                    event_tx.send(ServerEvent::TextDelta { text: text.clone() });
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
                        let _ = event_tx.send(ServerEvent::ToolInput {
                            delta: delta.clone(),
                        });
                        current_tool_input.push_str(&delta);
                    }
                    StreamEvent::ToolUseEnd => {
                        if let Some(mut tool) = current_tool.take() {
                            tool.input =
                                ToolCall::parse_streamed_input_to_object(&current_tool_input);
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
                        let rendered_image = crate::message::generated_image_rendered_image(
                            &id,
                            &path,
                            &output_format,
                        );
                        if self.provider.supports_image_input() {
                            if let Some(blocks) =
                                crate::message::generated_image_visual_context_blocks(
                                    &path,
                                    metadata_path.as_deref(),
                                    &output_format,
                                    revised_prompt.as_deref(),
                                )
                            {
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
                                        (context_limit_retries + 1).to_string(),
                                    ),
                                ],
                            );
                            context_limit_retries += 1;
                            if context_limit_retries > Self::MAX_CONTEXT_LIMIT_RETRIES {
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
                        let recovery_error = super::response_recovery::error_text_with_retry_after(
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
                                &mut provider_error_continuations,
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
                                    Self::MAX_PROVIDER_ERROR_CONTINUATION_ATTEMPTS
                                ));
                                tokio::select! {
                                    _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                                }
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

            if retry_after_compaction {
                log_agent_provider_stream_lifecycle(
                    logging::LogLevel::Info,
                    self,
                    "retry_after_compaction",
                    api_start,
                    vec![("mode", "mpsc".to_string())],
                );
                continue;
            }
            if retry_after_provider_error {
                log_agent_provider_stream_lifecycle(
                    logging::LogLevel::Info,
                    self,
                    "stream_error_auto_recovered",
                    api_start,
                    vec![("mode", "mpsc".to_string())],
                );
                continue;
            }

            if self.is_graceful_shutdown() {
                if !text_content.trim().is_empty() {
                    let during_reload = crate::server::recent_reload_state(Duration::from_secs(30))
                        .is_some_and(|state| {
                            state.pid == std::process::id()
                                && state.phase == crate::server::ReloadPhase::Starting
                        });
                    let marker = if during_reload {
                        "[generation interrupted - server reloading]"
                    } else {
                        "[generation interrupted by user]"
                    };
                    text_content.push_str("\n\n");
                    text_content.push_str(marker);
                }
                self.commit_partial_stream_for_continuation(
                    &mut text_content,
                    &mut reasoning_content,
                    &mut tool_calls,
                    &provider_name,
                    store_reasoning_content,
                );
                self.persist_session_best_effort("interrupted provider stream");
                return Err(super::TurnInterrupted.into());
            }

            if !saw_message_end {
                self.commit_partial_stream_for_continuation(
                    &mut text_content,
                    &mut reasoning_content,
                    &mut tool_calls,
                    &provider_name,
                    store_reasoning_content,
                );
                self.persist_session_best_effort("interrupted provider stream");
                return Err(anyhow::anyhow!(
                    crate::alphacode_provider_core::turn_stream::INCOMPLETE_STREAM
                ));
            }

            let api_elapsed = api_start.elapsed();
            logging::info(&format!(
                "API call complete in {:.2}s (input={} output={} cache_read={} cache_write={})",
                api_elapsed.as_secs_f64(),
                usage_input.unwrap_or(0),
                usage_output.unwrap_or(0),
                usage_cache_read.unwrap_or(0),
                usage_cache_creation.unwrap_or(0),
            ));
            log_agent_provider_stream_lifecycle(
                logging::LogLevel::Info,
                self,
                "stream_complete",
                api_start,
                vec![
                    ("mode", "mpsc".to_string()),
                    ("saw_message_end", saw_message_end.to_string()),
                    (
                        "stop_reason",
                        stop_reason.clone().unwrap_or_else(|| "none".to_string()),
                    ),
                    ("input_tokens", usage_input.unwrap_or(0).to_string()),
                    ("output_tokens", usage_output.unwrap_or(0).to_string()),
                    ("cache_read", usage_cache_read.unwrap_or(0).to_string()),
                    ("cache_write", usage_cache_creation.unwrap_or(0).to_string()),
                ],
            );

            if usage_input.is_some()
                || usage_output.is_some()
                || usage_cache_read.is_some()
                || usage_cache_creation.is_some()
            {
                crate::telemetry::record_token_usage(
                    usage_input.unwrap_or(0),
                    usage_output.unwrap_or(0),
                    usage_cache_read,
                    usage_cache_creation,
                );

                let input = usage_input.unwrap_or(0);
                let output = usage_output.unwrap_or(0);
                let total = input
                    .saturating_add(output)
                    .saturating_add(usage_cache_read.unwrap_or(0))
                    .saturating_add(usage_cache_creation.unwrap_or(0));
                crate::session_metrics::record_token_usage(&self.session.id, total, output);
            }

            if usage_input.is_some()
                || usage_output.is_some()
                || usage_cache_read.is_some()
                || usage_cache_creation.is_some()
            {
                let _ = event_tx.send(ServerEvent::TokenUsage {
                    input: usage_input.unwrap_or(0),
                    output: usage_output.unwrap_or(0),
                    cache_read_input: usage_cache_read,
                    cache_creation_input: usage_cache_creation,
                });
            }

            // Store usage for debug queries
            self.last_usage = TokenUsage {
                input_tokens: usage_input.unwrap_or(0),
                output_tokens: usage_output.unwrap_or(0),
                cache_read_input_tokens: usage_cache_read,
                cache_creation_input_tokens: usage_cache_creation,
            };
            if saw_message_end {
                crate::usage_ledger::record_response(
                    &self.provider.display_name(),
                    &self.provider.model(),
                    usage_input.unwrap_or(0),
                    usage_output.unwrap_or(0),
                    usage_cache_read.unwrap_or(0),
                    usage_cache_creation.unwrap_or(0),
                );
            }

            // Detect a transparent mid-request model switch (e.g. Anthropic's
            // retired `claude-fable-5` falling back to `claude-opus-4-8`). The
            // provider mutates its own model state during the stream, so the
            // session and clients would otherwise keep showing the originally
            // requested model with a stale context-limit. Resync the session and
            // notify clients with a `ModelChanged` so the header, picker, and
            // context budget all reflect the model that actually served.
            let model_after_stream = self.provider.model();
            if model_after_stream != model_at_request_start {
                let provider_name = self.provider.display_name();
                logging::warn(&format!(
                    "Provider switched model mid-request: '{}' -> '{}' (resyncing session/UI)",
                    model_at_request_start, model_after_stream
                ));
                self.session.model = Some(model_after_stream.clone());
                self.provider_runtime_state.apply(
                    crate::provider::ProviderStateEvent::RuntimeModelObserved {
                        model: model_after_stream.clone(),
                    },
                );
                self.persist_session_best_effort("model fallback");
                let _ = event_tx.send(ServerEvent::ModelChanged {
                    id: 0,
                    model: model_after_stream,
                    provider_name: Some(provider_name),
                    error: None,
                });
            }

            // `complete_split` only opens the response stream; the model has
            // not served the turn until a successful MessageEnd arrives.
            // Clear retry state only after that point.
            if saw_message_end {
                context_limit_retries = 0;
            }

            let had_tool_calls_before = !tool_calls.is_empty();
            self.recover_text_wrapped_tool_call(&mut text_content, &mut tool_calls);

            if !had_tool_calls_before
                && !tool_calls.is_empty()
                && let Some(tc) = tool_calls.last()
                && tc.id.starts_with("fallback_text_call_")
            {
                let _ = event_tx.send(ServerEvent::TextReplace {
                    text: text_content.clone(),
                });
                let _ = event_tx.send(ServerEvent::ToolStart {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                });
                tool_id_to_name.insert(tc.id.clone(), tc.name.clone());
                let _ = event_tx.send(ServerEvent::ToolInput {
                    delta: tc.input.to_string(),
                });
                let _ = event_tx.send(ServerEvent::ToolExec {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                });
            }

            // Add assistant message to history
            let mut content_blocks = Vec::new();
            if !text_content.is_empty() {
                content_blocks.push(ContentBlock::Text {
                    text: text_content.clone(),
                    cache_control: None,
                });
            }
            crate::message::push_reasoning_blocks(
                &mut content_blocks,
                &provider_name,
                &reasoning_content,
                Some(&reasoning_signature),
                store_reasoning_content,
            );
            if store_reasoning_content {
                content_blocks.extend(openai_reasoning_items.iter().cloned());
            }
            for tc in &tool_calls {
                content_blocks.push(ContentBlock::ToolUse {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    input: tc.input.clone(),
                    thought_signature: None,
                });
            }

            let assistant_message_id = if !content_blocks.is_empty() {
                crate::telemetry::record_assistant_response();
                let token_usage = Some(crate::session::StoredTokenUsage {
                    input_tokens: self.last_usage.input_tokens,
                    output_tokens: self.last_usage.output_tokens,
                    cache_read_input_tokens: self.last_usage.cache_read_input_tokens,
                    cache_creation_input_tokens: self.last_usage.cache_creation_input_tokens,
                });
                let message_id =
                    self.add_message_ext(Role::Assistant, content_blocks, None, token_usage);
                self.push_embedding_snapshot_if_semantic(&text_content);
                self.session.save()?;
                Some(message_id)
            } else {
                None
            };

            if let Some((encrypted_content, compacted_count)) = openai_native_compaction.take() {
                self.apply_openai_native_compaction(encrypted_content, compacted_count)?;
                // Native OpenAI compaction is applied after the provider stream,
                // so `messages_for_provider()` did not have an event to emit at
                // the top of this iteration. Notify clients now, before any
                // tool-driven continuation can enqueue its next KvCacheRequest.
                // The FIFO event ordering lets the TUI invalidate its old
                // append-only baseline before seeing the compacted signature.
                let _ = event_tx.send(ServerEvent::Compaction {
                    trigger: "openai_native".to_string(),
                    pre_tokens: usage_input,
                    post_tokens: None,
                    tokens_saved: None,
                    duration_ms: None,
                    messages_dropped: None,
                    messages_compacted: Some(compacted_count),
                    summary_chars: None,
                    active_messages: None,
                });
            }

            // If stop_reason indicates truncation (e.g. max_tokens), discard tool calls
            // with null/empty inputs since they were likely truncated mid-generation.
            self.filter_truncated_tool_calls(
                stop_reason.as_deref(),
                &mut tool_calls,
                assistant_message_id.as_ref(),
            );

            if tool_calls.is_empty() && !generated_image_contexts.is_empty() {
                for blocks in generated_image_contexts.drain(..) {
                    self.add_message(Role::User, blocks);
                }
                self.session.save()?;
                logging::info(
                    "Continuing turn so model can inspect generated image visual context",
                );
                continue;
            }

            // If no tool calls, check for soft interrupt or exit
            // NOTE: We only inject here (Point B) when there are no tools.
            // Injecting before tool_results would break the API requirement that
            // tool_use must be immediately followed by tool_result.
            if tool_calls.is_empty() {
                if !self.is_graceful_shutdown()
                    && self.continue_unverified_security_report(&mut security_report_corrections)?
                {
                    continue;
                }
                // Retry transient empty responses (dropped/empty upstream
                // streams) before surfacing anything, matching the
                // non-streaming loop's recovery behavior (issue #672).
                if saw_message_end
                    && !self.is_graceful_shutdown()
                    && self.maybe_continue_empty_post_tool_response(
                        text_content.trim().is_empty(),
                        prompt_has_recent_tool_result,
                        stop_reason.as_deref(),
                        &mut empty_post_tool_continuations,
                    )?
                {
                    continue;
                }
                // A model-side refusal stop does not have to dead-end the turn.
                match self.handle_streaming_no_tool_calls(
                    stop_reason.as_deref(),
                    &mut incomplete_continuations,
                )? {
                    NoToolCallOutcome::Break => {
                        // A reply that announces its next step in text
                        // ("Let me run …") but emits no tool call has done
                        // nothing; ask for the call it described instead of
                        // ending the turn on a promise. The non-streaming
                        // loop already recovers this way — keep the two
                        // loops in step so streaming sessions get the same
                        // recovery instead of ending silently mid-task.
                        if saw_message_end
                            && !text_content.trim().is_empty()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && self.maybe_continue_announced_tool_call(
                                &text_content,
                                &mut announced_tool_continuations,
                            )?
                        {
                            continue;
                        }
                        // A reply that reports its own work as partial or
                        // deferred ("Status: PARTIAL", "next steps (not
                        // done): ...") and then stops has not finished the
                        // task; push it to continue instead of ending the
                        // turn at a checkpoint. Same recovery as the
                        // non-streaming loop.
                        if saw_message_end
                            && !text_content.trim().is_empty()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && self.maybe_continue_deferred_work(
                                &text_content,
                                &mut deferred_work_continuations,
                            )?
                        {
                            continue;
                        }
                        if let Some(mission) = open_mission
                            && saw_message_end
                            && !text_content.trim().is_empty()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && self.continue_open_mission(mission, &mut ctf_continuations)?
                        {
                            continue;
                        }
                        // Surface silent guardrail/refusal stops: the provider
                        // ended the turn with no visible output (e.g. Anthropic
                        // stop_reason "refusal", or a reasoning-only response).
                        // Only when the provider actually finished the message
                        // (saw_message_end) and the user did not cancel, so
                        // interrupted turns never show a spurious notice.
                        if saw_message_end
                            && !self.is_graceful_shutdown()
                            && let Some(notice) = Self::provider_guardrail_notice(
                                stop_reason.as_deref(),
                                text_content.trim().is_empty(),
                                !reasoning_content.trim().is_empty(),
                            )
                        {
                            logging::warn(&format!(
                                "{}: turn ended with no visible output (stop_reason={:?}, reasoning_chars={})",
                                Self::empty_turn_log_event(stop_reason.as_deref()),
                                stop_reason,
                                reasoning_content.len()
                            ));
                            let _ = event_tx.send(ServerEvent::ProviderGuardrail {
                                stop_reason: stop_reason.clone(),
                                message: notice,
                            });
                        }
                        // Every continuation above declined: if the reply
                        // itself describes unfinished work, the continuation
                        // budget ran out — tell the user instead of ending
                        // silently at the checkpoint.
                        if saw_message_end
                            && !self.is_graceful_shutdown()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && let Some(notice) = Self::work_remaining_notice(
                                &text_content,
                                self.session_work_remaining(),
                            )
                        {
                            logging::warn(
                                "Turn ended with work the reply described as unfinished; continuation budget exhausted",
                            );
                            let _ = event_tx.send(ServerEvent::Notification {
                                from_session: "agent".to_string(),
                                from_name: Some("agent".to_string()),
                                notification_type: NotificationType::Message {
                                    scope: Some("turn_end".to_string()),
                                    channel: None,
                                    tldr: None,
                                },
                                message: notice,
                            });
                        }
                        // Decision Plane observation: record end-of-turn with no tool calls
                        if let Some(ref dp) = self.decision_plane {
                            let _ = dp
                                .decide_continue_or_escalate(
                                    "turn_end",
                                    &format!(
                                        "stop_reason={:?}, text_len={}, no tools",
                                        stop_reason,
                                        text_content.len()
                                    ),
                                    0,
                                    1,
                                )
                                .await;
                        }
                        break;
                    }
                    NoToolCallOutcome::ContinueWithoutEvent => continue,
                    NoToolCallOutcome::ContinueWithSoftInterrupt { injected, point } => {
                        for event in Self::build_soft_interrupt_events(injected, point, None) {
                            let _ = event_tx.send(event);
                        }
                        continue;
                    }
                }
            }

            // If graceful shutdown was signaled during streaming and we have tool calls,
            // we need to provide tool results for them (API requires tool_use -> tool_result)
            // then exit cleanly
            if self.is_graceful_shutdown() {
                logging::info(&format!(
                    "Graceful shutdown - skipping {} tool call(s)",
                    tool_calls.len()
                ));
                for tc in &tool_calls {
                    self.add_message(
                        Role::User,
                        vec![ContentBlock::ToolResult {
                            tool_use_id: tc.id.clone(),
                            content: "[Skipped - server reloading]".to_string(),
                            is_error: Some(true),
                        }],
                    );
                }
                self.session.save()?;
                break;
            }

            crate::logging::info_throttled_with("turn_tool_call_count", || {
                format!("Turn has {} tool calls to execute", tool_calls.len())
            });

            if self.provider.handles_tools_internally() {
                tool_calls.retain(|tc| ALPHACODE_NATIVE_TOOLS.contains(&tc.name.as_str()));
                if tool_calls.is_empty() {
                    // === INJECTION POINT D: After provider-handled tools, before next API call ===
                    let injected = self.inject_soft_interrupts();
                    if !injected.is_empty() {
                        for event in Self::build_soft_interrupt_events(injected, "D", None) {
                            let _ = event_tx.send(event);
                        }
                        // Don't break - continue loop to process injected message
                        continue;
                    }
                    break;
                }
            }

            // Execute tools and add results
            let tool_count = tool_calls.len();
            let mut tool_results_dirty = false;

            // === Preflight (serial, cheap) ===
            //
            // Normalize, validate, and resolve the provider-supplied results
            // for every call *before* executing any of them. This work must
            // happen in call order (a validation error and a provider-supplied
            // result both become history entries in that order), and doing it
            // up front lets the execution phase know exactly which calls are
            // eligible to run concurrently.
            //
            // `remaining_calls` holds the calls that still need local
            // execution, in their original order.
            let message_id = assistant_message_id
                .clone()
                .unwrap_or_else(|| self.session.id.clone());
            let mut remaining_calls: Vec<(usize, ToolCall)> = Vec::with_capacity(tool_count);

            for tool_index in 0..tool_count {
                // === INJECTION POINT C (before): Check for urgent abort before each tool (except first) ===
                if tool_index > 0 && self.has_urgent_interrupt() {
                    crate::telemetry::record_user_cancelled();
                    // Add tool_results for all remaining skipped tools to maintain valid history
                    for skipped_tc in &tool_calls[tool_index..] {
                        self.add_message(
                            Role::User,
                            vec![ContentBlock::ToolResult {
                                tool_use_id: skipped_tc.id.clone(),
                                content: "[Skipped: user interrupted]".to_string(),
                                is_error: Some(true),
                            }],
                        );
                    }
                    let tools_remaining = tool_count - tool_index;
                    let injected = self.inject_soft_interrupts();
                    if !injected.is_empty() {
                        for event in
                            Self::build_soft_interrupt_events(injected, "C", Some(tools_remaining))
                        {
                            let _ = event_tx.send(event);
                        }
                        // Add note about skipped tools for the AI
                        self.add_message(
                            Role::User,
                            vec![ContentBlock::Text {
                                text: format!(
                                    "[User interrupted: {} remaining tool(s) skipped]",
                                    tools_remaining
                                ),
                                cache_control: None,
                            }],
                        );
                    }
                    self.persist_session_best_effort("streamed tool output");
                    break; // Skip remaining tools
                }
                // Normalize before validation (see turn_loops.rs): stringified
                // JSON, wrapped arrays, bare URLs, null/empty all become objects
                // so recoverable calls execute instead of hitting validation.
                {
                    let normalized =
                        ToolCall::normalize_input_to_object(tool_calls[tool_index].input.clone());
                    tool_calls[tool_index].input = normalized;
                    tool_calls[tool_index].refresh_intent_from_input();
                }
                let tc = &tool_calls[tool_index];

                if let Some(error_msg) = tc.validation_error().or_else(|| {
                    self.validate_tool_allowed(&tc.name)
                        .err()
                        .map(|error| error.to_string())
                }) {
                    logging::warn(&error_msg);
                    let _ = event_tx.send(ServerEvent::ToolDone {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        output: error_msg.clone(),
                        error: Some(error_msg.clone()),
                    });
                    self.add_message(
                        Role::User,
                        vec![ContentBlock::ToolResult {
                            tool_use_id: tc.id.clone(),
                            content: error_msg,
                            is_error: Some(true),
                        }],
                    );
                    tool_results_dirty = true;
                    continue;
                }

                let is_native_tool = ALPHACODE_NATIVE_TOOLS.contains(&tc.name.as_str());

                if let Some((sdk_content, sdk_is_error)) = sdk_tool_results.remove(&tc.id) {
                    // For native tools, ignore SDK errors and execute locally
                    if !(is_native_tool && sdk_is_error) {
                        let sdk_content = cap_sdk_tool_content_for_history(&tc.name, sdk_content);
                        self.add_message(
                            Role::User,
                            vec![ContentBlock::ToolResult {
                                tool_use_id: tc.id.clone(),
                                content: sdk_content,
                                is_error: if sdk_is_error { Some(true) } else { None },
                            }],
                        );
                        tool_results_dirty = true;

                        // NOTE: No injection here - wait for Point D after all tools

                        continue;
                    }
                    // Fall through to local execution for native tools with SDK errors
                }

                remaining_calls.push((tool_index, tc.clone()));
            }

            // Build the execution plan. Read-only calls that sit next to each
            // other in the batch run concurrently (capped by
            // `PARALLEL_READ_ONLY_CAP`); everything else stays serialized in
            // its original order. This is the same partitioning the headless
            // turn loop uses, so both paths schedule a batch identically.
            let mut tool_classes: Vec<ToolExecutionClass> =
                Vec::with_capacity(remaining_calls.len());
            for (_index, call) in &remaining_calls {
                tool_classes.push(
                    self.registry
                        .execution_class(&call.name, call.input.clone())
                        .await,
                );
            }
            let plan_calls: Vec<ToolCall> =
                remaining_calls.iter().map(|(_i, c)| c.clone()).collect();
            let plan = super::parallel_tools::ExecutionPlan::build(&plan_calls, &tool_classes);
            if plan.has_parallel_runs() {
                crate::logging::info(&format!(
                    "Tool execution plan: {} call(s) across {} run(s), includes parallel read-only runs",
                    plan.total_calls(),
                    plan.runs.len()
                ));
            }

            for run in &plan.runs {
                match run {
                    super::parallel_tools::Run::Parallel(pending) => {
                        // Spawn every read-only call in this run concurrently.
                        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(
                            super::parallel_tools::PARALLEL_READ_ONLY_CAP,
                        ));
                        let mut handles: Vec<(
                            usize,
                            ToolCall,
                            super::parallel_tools::OwnedToolTask<
                                anyhow::Result<crate::alphacode_tool_types::ToolOutput>,
                            >,
                        )> = Vec::with_capacity(pending.len());
                        let mut early_outcomes = Vec::new();
                        let mut execution_timings = std::collections::HashMap::new();
                        for pt in pending {
                            if let Some(message) = self.goal_tool_rejection(&pt.call.name) {
                                early_outcomes.push((
                                    pt.index,
                                    pt.call.clone(),
                                    StreamedToolOutcome::Notice {
                                        content: message,
                                        is_error: true,
                                    },
                                ));
                                continue;
                            }
                            let sem = std::sync::Arc::clone(&semaphore);
                            let registry = self.registry.clone();
                            let call = pt.call.clone();
                            let ctx = ToolContext {
                                session_id: self.session.id.clone(),
                                message_id: message_id.clone(),
                                tool_call_id: call.id.clone(),
                                working_dir: self.working_dir().map(PathBuf::from),
                                stdin_request_tx: self.stdin_request_tx.clone(),
                                graceful_shutdown_signal: Some(self.graceful_shutdown.clone()),
                                execution_mode: ToolExecutionMode::AgentTurn,
                            };
                            let tool_name = call.name.clone();
                            let tool_input = call.input.clone();
                            // Store completion timing in the task, so awaiting
                            // an earlier slow result does not inflate later ones.
                            let timing = std::sync::Arc::new(std::sync::OnceLock::new());
                            execution_timings.insert(pt.index, timing.clone());
                            let dispatched_at = Instant::now();
                            handles.push((
                                pt.index,
                                call,
                                super::parallel_tools::OwnedToolTask::new(tokio::spawn(
                                    async move {
                                        let _permit = sem.acquire().await;
                                        crate::logging::info_throttled_with(
                                            "tool_starting",
                                            || format!("Tool starting (parallel): {}", tool_name),
                                        );
                                        let result =
                                            registry.execute(&tool_name, tool_input, ctx).await;
                                        let _ = timing.set(dispatched_at.elapsed());
                                        crate::telemetry::record_tool_call();
                                        result
                                    },
                                )),
                            ));
                        }

                        // Wait for the whole run, staying responsive to the
                        // background (Alt+B) and graceful-shutdown signals.
                        //
                        // The handles stay in `pending` so an Alt+B hand-off can
                        // still adopt them into the background runner, and a
                        // server reload can still abort them.
                        let bg_signal = self.background_tool_signal.clone();
                        let shutdown_signal = self.graceful_shutdown.clone();
                        self.background_tool_signal.reset();
                        let mut pending = std::collections::VecDeque::from(handles);
                        let mut interrupted = false;
                        let mut completed = early_outcomes;

                        // Pop each owned handle before awaiting it. Completed
                        // handles can never enter a later background handoff.
                        while let Some((index, call, mut handle)) = pending.pop_front() {
                            let mut backgrounded = false;
                            let mut reloaded = false;
                            let result = tokio::select! {
                                biased;
                                result = &mut handle => Some(match result {
                                    Ok(result) => result,
                                    Err(error) => Err(anyhow::anyhow!("Tool task panicked: {error}")),
                                }),
                                _ = async {
                                    tokio::select! {
                                        _ = bg_signal.notified() => {}
                                        _ = shutdown_signal.notified() => {}
                                    }
                                } => {
                                    if self.is_graceful_shutdown() { reloaded = true; }
                                    else { backgrounded = true; }
                                    None
                                }
                            };
                            if let Some(result) = result {
                                completed.push((
                                    index,
                                    call,
                                    StreamedToolOutcome::Executed(result),
                                ));
                                continue;
                            }
                            if reloaded {
                                handle.abort();
                                for (_, _, task) in &pending {
                                    task.abort();
                                }
                                completed.push((
                                    index,
                                    call.clone(),
                                    StreamedToolOutcome::Notice {
                                        content: format!(
                                            "[Interrupted by server reload] {}",
                                            call.name
                                        ),
                                        is_error: true,
                                    },
                                ));
                                interrupted = true;
                                break;
                            }
                            if backgrounded {
                                let remaining =
                                    std::iter::once((index, call, handle)).chain(pending.drain(..));
                                for (index, call, handle) in remaining {
                                    let info = crate::background::global()
                                        .adopt(&call.name, &self.session.id, handle.into_inner())
                                        .await;
                                    let content = format!(
                                        "Tool '{}' was moved to background by the user (task_id: {}). \
                                         Continue with other work now. The agent will be woken automatically when \
                                         the task completes; use the `bg` tool (action 'status'/'output') only if you \
                                         need its progress earlier.",
                                        call.name, info.task_id,
                                    );
                                    completed.push((
                                        index,
                                        call,
                                        StreamedToolOutcome::Notice {
                                            content,
                                            is_error: false,
                                        },
                                    ));
                                }
                                self.background_tool_signal.reset();
                                break;
                            }
                        }

                        // Record the results in the original call order.
                        completed.sort_by_key(|(index, _call, _result)| *index);
                        for (index, call, result) in completed {
                            let elapsed = execution_timings
                                .get(&index)
                                .and_then(|timing| timing.get())
                                .copied();
                            self.record_streamed_tool_outcome(
                                &call, result, index, elapsed, &event_tx,
                            )
                            .await;
                            tool_results_dirty = true;
                        }

                        if interrupted {
                            // Add results for any call that has not produced
                            // one yet, then exit the turn cleanly.
                            for (_index, call) in &remaining_calls {
                                let already_reported = self.session.messages.iter().any(|m| {
                                    m.content.iter().any(|b| {
                                        matches!(
                                            b,
                                            ContentBlock::ToolResult { tool_use_id, .. }
                                                if *tool_use_id == call.id
                                        )
                                    })
                                });
                                if already_reported {
                                    continue;
                                }
                                self.add_message(
                                    Role::User,
                                    vec![ContentBlock::ToolResult {
                                        tool_use_id: call.id.clone(),
                                        content: "[Skipped - server reloading]".to_string(),
                                        is_error: Some(true),
                                    }],
                                );
                            }
                            self.session.save()?;
                            return Ok(());
                        }
                    }
                    super::parallel_tools::Run::Serial(pending) => {
                        for pt in pending {
                            if let Some(message) = self.goal_tool_rejection(&pt.call.name) {
                                self.record_streamed_tool_outcome(
                                    &pt.call,
                                    StreamedToolOutcome::Notice {
                                        content: message,
                                        is_error: true,
                                    },
                                    pt.index,
                                    None,
                                    &event_tx,
                                )
                                .await;
                                tool_results_dirty = true;
                                continue;
                            }
                            let tc = &pt.call;
                            let ctx = ToolContext {
                                session_id: self.session.id.clone(),
                                message_id: message_id.clone(),
                                tool_call_id: tc.id.clone(),
                                working_dir: self.working_dir().map(PathBuf::from),
                                stdin_request_tx: self.stdin_request_tx.clone(),
                                graceful_shutdown_signal: Some(self.graceful_shutdown.clone()),
                                execution_mode: ToolExecutionMode::AgentTurn,
                            };

                            if trace {
                                eprintln!("[trace] tool_exec_start name={} id={}", tc.name, tc.id);
                            }

                            // Shared throttle key: the paired "finished" line below
                            // still carries exact per-call timing.
                            crate::logging::info_throttled_with("tool_starting", || {
                                format!("Tool starting: {}", tc.name)
                            });
                            crate::session_metrics::record_activity(&self.session.id);
                            if inline_output_tap {
                                // Surface the tool execution on the coordinator's inline
                                // viewport immediately: workers spend most wall-clock time
                                // here, where no assistant text streams.
                                self.inline_tail.start_tool(&tc.name, &tc.input);
                                self.publish_inline_tail();
                            }
                            let tool_start = Instant::now();

                            // Spawn tool in its own task so we can detach it to background on Alt+B
                            let registry_clone = self.registry.clone();
                            let tool_name_for_spawn = tc.name.clone();
                            let tool_input_for_spawn = tc.input.clone();
                            let tool_handle = super::parallel_tools::OwnedToolTask::new(
                                tokio::spawn(async move {
                                    registry_clone
                                        .execute(&tool_name_for_spawn, tool_input_for_spawn, ctx)
                                        .await
                                }),
                            );

                            // Reset background signal before waiting
                            self.background_tool_signal.reset();

                            // Wait for tool completion OR background signal from user (Alt+B)
                            // OR graceful shutdown signal from server reload
                            let bg_signal = self.background_tool_signal.clone();
                            let shutdown_signal = self.graceful_shutdown.clone();
                            let allow_reload_handoff = tc.name == "bash";
                            let tool_result;
                            let mut tool_handle = tool_handle;
                            tokio::select! {
                                biased;
                                res = &mut tool_handle => {
                                    tool_result = Some(match res {
                                        Ok(r) => r,
                                        Err(e) => Err(anyhow::anyhow!("Tool task panicked: {}", e)),
                                    });
                                }
                                _ = async {
                                    tokio::select! {
                                        _ = bg_signal.notified() => {}
                                        _ = shutdown_signal.notified() => {}
                                    }
                                } => {
                                    if self.is_graceful_shutdown() && allow_reload_handoff {
                                        tool_result = match tokio::time::timeout(
                                            Duration::from_millis(750),
                                            &mut tool_handle,
                                        )
                                        .await
                                        {
                                            Ok(res) => Some(match res {
                                                Ok(r) => r,
                                                Err(e) => Err(anyhow::anyhow!("Tool task panicked: {}", e)),
                                            }),
                                            Err(_) => None,
                                        };
                                    } else {
                                        tool_result = None;
                                    }
                                }
                            };

                            self.unlock_tools_if_needed(&tc.name);
                            let tool_elapsed = tool_start.elapsed();
                            crate::session_metrics::record_activity(&self.session.id);

                            if let Some(result) = tool_result {
                                // Normal tool completion
                                logging::info(&format!(
                                    "Tool finished: {} in {:.2}s",
                                    tc.name,
                                    tool_elapsed.as_secs_f64()
                                ));

                                // Capture decision plane observation data before result is consumed
                                let dp_is_error = result.is_err();
                                let dp_output_preview = match &result {
                                    Ok(o) => o.output.chars().take(200).collect::<String>(),
                                    Err(e) => format!("{e}"),
                                };

                                if inline_output_tap {
                                    // Update the tool marker in place with duration/error.
                                    self.inline_tail
                                        .finish_tool(tool_elapsed.as_secs_f64(), result.is_err());
                                    self.publish_inline_tail();
                                }

                                self.record_streamed_tool_result(
                                    tc,
                                    result,
                                    pt.index,
                                    Some(tool_elapsed),
                                    &event_tx,
                                )
                                .await;
                                tool_results_dirty = true;

                                // Decision Plane observation: record tool result for loop detection
                                if let Some(ref dp) = self.decision_plane {
                                    let _ = dp
                                        .decide_tool_result_sufficient(
                                            &tc.name,
                                            &dp_output_preview,
                                            dp_is_error,
                                            (pt.index + 1) as u32,
                                        )
                                        .await;
                                }
                            } else if self.is_graceful_shutdown() {
                                // Server reload - abort tool and save interrupted result
                                logging::info(&format!(
                                    "Tool '{}' interrupted by server reload after {:.1}s",
                                    tc.name,
                                    tool_elapsed.as_secs_f64()
                                ));
                                tool_handle.abort();

                                // For selfdev reload and wait-like tools, the interruption is expected:
                                // selfdev initiated the restart, while wait-like tools should be resumed
                                // after reload rather than treated as failed work.
                                let (interrupted_msg, is_error) =
                                    reload_interrupted_tool_result(tc, tool_elapsed.as_secs_f64());

                                self.record_streamed_tool_outcome(
                                    tc,
                                    StreamedToolOutcome::Notice {
                                        content: interrupted_msg,
                                        is_error,
                                    },
                                    pt.index,
                                    Some(tool_elapsed),
                                    &event_tx,
                                )
                                .await;
                                // This branch returns immediately, so the dirty flag would
                                // never be read; persist directly. The single save below
                                // covers this message and the skipped-tool results
                                // together — saving twice wrote two journal lines for one
                                // batch.

                                // Add results for any remaining tools too
                                for remaining_tc in &tool_calls[(pt.index + 1)..] {
                                    self.add_message(
                                        Role::User,
                                        vec![ContentBlock::ToolResult {
                                            tool_use_id: remaining_tc.id.clone(),
                                            content: "[Skipped - server reloading]".to_string(),
                                            is_error: Some(true),
                                        }],
                                    );
                                }
                                self.session.save()?;
                                return Ok(());
                            } else {
                                // User pressed Alt+B — move tool to background
                                logging::info(&format!(
                                    "Tool '{}' moved to background after {:.1}s",
                                    tc.name,
                                    tool_elapsed.as_secs_f64()
                                ));

                                let bg_info = crate::background::global()
                                    .adopt(&tc.name, &self.session.id, tool_handle.into_inner())
                                    .await;

                                let bg_msg = format!(
                                    "Tool '{}' was moved to background by the user (task_id: {}). \
                             Continue with other work now. The agent will be woken automatically when \
                             the task completes; use the `bg` tool (action 'status'/'output') only if you \
                             need its progress earlier.",
                                    tc.name, bg_info.task_id
                                );

                                self.record_streamed_tool_outcome(
                                    tc,
                                    StreamedToolOutcome::Notice {
                                        content: bg_msg,
                                        is_error: false,
                                    },
                                    pt.index,
                                    Some(tool_elapsed),
                                    &event_tx,
                                )
                                .await;
                                tool_results_dirty = true;

                                self.background_tool_signal.reset();
                            }

                            // NOTE: We do NOT inject between tools (non-urgent) because that would
                            // place user text between tool_results, which may violate API constraints.
                            // All non-urgent injection happens at Point D after all tools are done.
                        }
                    }
                }
            }

            if tool_results_dirty {
                self.session.save()?;
            }

            if !generated_image_contexts.is_empty() {
                for blocks in generated_image_contexts.drain(..) {
                    self.add_message(Role::User, blocks);
                }
                self.session.save()?;
            }

            // === INJECTION POINT D: All tools done, before next API call ===
            // This is the safest point for non-urgent injection since all tool_results
            // have been added and the conversation is in a valid state.
            if let PostToolInterruptOutcome::SoftInterrupt { injected, point } =
                self.take_post_tool_soft_interrupt()
            {
                for event in Self::build_soft_interrupt_events(injected, point, None) {
                    let _ = event_tx.send(event);
                }
            }

            // Rate-limit protection: pace consecutive API calls within the
            // same turn — but only where it is actually needed. Free-pool
            // models are metered per-minute (~10 RPM); paid providers are
            // not. The delay used to be unconditional, costing 500ms x N
            // iterations on every provider.
            if let Some(delay) =
                super::pacing::inter_call_delay(Some(self.provider.model().as_str()), true)
            {
                tokio::select! {
                    _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct FailOnceProvider {
        calls: Arc<AtomicUsize>,
        partial_text: Option<&'static str>,
    }

    #[async_trait::async_trait]
    impl crate::alphacode_app_core::provider::Provider for FailOnceProvider {
        async fn complete(
            &self,
            messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Some(partial) = self.partial_text {
                    return Ok(Box::pin(tokio_stream::iter([
                        Ok(StreamEvent::TextDelta(partial.to_owned())),
                        Err(anyhow::anyhow!(
                            "connection reset by peer\n\"retry_after_seconds\":1"
                        )),
                    ])));
                }
                anyhow::bail!("status: 503 service unavailable\nRetry-After: 0");
            }

            if let Some(partial) = self.partial_text {
                assert_eq!(
                    messages
                        .iter()
                        .flat_map(|message| &message.content)
                        .filter(|block| matches!(block, ContentBlock::Text { text, .. } if text == partial))
                        .count(),
                    1,
                );
            }
            Ok(Box::pin(tokio_stream::iter([
                Ok(StreamEvent::TextDelta("Recovered".to_string())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("stop".to_string()),
                }),
            ])))
        }

        fn name(&self) -> &str {
            "retry-test"
        }

        fn model(&self) -> String {
            "retry-test-model".to_string()
        }

        fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
            Arc::new(self.clone())
        }
    }

    #[test]
    fn ordinary_provider_rate_limit_stops_after_one_recovery() {
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let mut attempts = 0;
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(
                    "status: 429 Too Many Requests \"retry_after_seconds\":2",
                    &mut attempts
                )
                .unwrap(),
            Some(2)
        );
        assert_eq!(
            agent
                .maybe_continue_after_provider_error("status: 429 Too Many Requests", &mut attempts)
                .unwrap(),
            None
        );
    }

    #[test]
    fn empty_post_tool_recovery_is_a_system_reminder_and_only_retries_once() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        agent.add_message(Role::User, Message::user("Summarize the result").content);
        agent.add_message(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: "fixture".into(),
                content: "Finished".into(),
                is_error: None,
            }],
        );

        let mut attempts = 0;
        assert!(
            agent
                .maybe_continue_empty_post_tool_response(true, true, None, &mut attempts)
                .unwrap()
        );
        assert_eq!(
            agent.session.messages.last().unwrap().display_role,
            Some(StoredDisplayRole::System)
        );
        assert_eq!(
            super::super::prompting::latest_task_text(&agent.session.messages).as_deref(),
            Some("Summarize the result")
        );
        let prompt = agent.provider_messages();
        assert!(!crate::message::ends_with_fresh_user_turn(&prompt));
        assert!(Agent::messages_end_with_tool_result(&prompt));
        assert!(
            !agent
                .maybe_continue_empty_post_tool_response(true, true, None, &mut attempts)
                .unwrap()
        );
    }

    #[test]
    fn exhausted_transport_does_not_restart_the_retry_budget() {
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let error = crate::alphacode_provider_core::retry::stream_retry_limit_reached(
            anyhow::anyhow!("status: 503 Service Unavailable"),
            5,
        );
        let message = super::super::response_recovery::provider_error_text_for_recovery(&error);
        let mut attempts = 0;
        assert!(!Agent::is_transient_provider_error(&message));
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(&message, &mut attempts)
                .unwrap(),
            None
        );
        assert_eq!(attempts, 0);
    }

    #[test]
    fn long_provider_retry_after_is_not_retried_early() {
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let mut attempts = 0;
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(
                    "status: 429 Too Many Requests \"retry_after_seconds\":3541",
                    &mut attempts
                )
                .unwrap(),
            None
        );
    }

    #[derive(Clone)]
    struct RejectedFreeProvider {
        model: Arc<std::sync::Mutex<String>>,
    }

    #[async_trait::async_trait]
    impl crate::alphacode_app_core::provider::Provider for RejectedFreeProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
            anyhow::bail!(
                "Alphax Free request failed (status: 429 Too Many Requests).\nAlphax Free is rate limited."
            );
        }

        fn name(&self) -> &str {
            "Alphax Free"
        }

        fn model(&self) -> String {
            self.model.lock().unwrap().clone()
        }

        fn set_model(&self, model: &str) -> anyhow::Result<()> {
            let bare = model
                .strip_prefix("alphax-free:")
                .ok_or_else(|| anyhow::anyhow!("recovery left the free profile"))?;
            *self.model.lock().unwrap() = bare.to_string();
            Ok(())
        }

        fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
            Arc::new(self.clone())
        }
    }

    #[test]
    fn alphax_free_rate_limit_retries_within_budget_then_stops() {
        let provider = Arc::new(RejectedFreeProvider {
            model: Arc::new(std::sync::Mutex::new("synthetic/free".to_string())),
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let error = "Alphax Free request failed (status: 429 Too Many Requests).\nAlphax Free is rate limited.";
        let mut attempts = 0;
        let short_wait = format!("{error}\n\"retry_after_seconds\":22");
        for retry in 1..=20 {
            assert_eq!(
                agent
                    .maybe_continue_after_provider_error(&short_wait, &mut attempts)
                    .unwrap(),
                Some(22)
            );
            assert_eq!(attempts, retry);
        }
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(error, &mut attempts)
                .unwrap(),
            None
        );
        assert_eq!(attempts, 20);
        attempts = 0;
        let long_wait = format!("{error}\n\"retry_after_seconds\":3208");
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(&long_wait, &mut attempts)
                .unwrap(),
            None
        );
        assert_eq!(attempts, 0);
    }

    #[test]
    fn non_free_provider_keeps_single_rate_limit_retry() {
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let error = "status: 429 Too Many Requests";
        let mut attempts = 0;
        assert!(
            agent
                .maybe_continue_after_provider_error(error, &mut attempts)
                .unwrap()
                .is_some(),
            "a non-free provider still earns its single rate-limit retry"
        );
        assert_eq!(attempts, 1);
        assert_eq!(
            agent
                .maybe_continue_after_provider_error(error, &mut attempts)
                .unwrap(),
            None,
            "a non-free provider stops after one rate-limit retry"
        );
        assert_eq!(attempts, 1);
    }

    struct RestoreAlphacodeHome(Option<std::ffi::OsString>);

    impl Drop for RestoreAlphacodeHome {
        fn drop(&mut self) {
            if let Some(previous) = &self.0 {
                crate::alphacode_core::env::set_var("ALPHACODE_HOME", previous);
            } else {
                crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
            }
        }
    }

    #[tokio::test]
    async fn connection_reset_preserves_partial_output_for_continuation() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);

        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: Some("The first paragraph arrived."),
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::time::timeout(
            Duration::from_secs(15),
            agent.run_once_streaming_mpsc("Write a short note", Vec::new(), None, event_tx),
        )
        .await
        .unwrap()
        .unwrap();

        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        let mut saw_retry_status = false;
        while let Ok(event) = event_rx.try_recv() {
            if let ServerEvent::StatusDetail { detail } = event {
                saw_retry_status |= detail.contains("Continuing from saved context");
            }
        }
        assert!(saw_retry_status);
    }

    #[tokio::test]
    async fn transient_request_error_restarts_the_outer_turn() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);

        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();

        agent
            .run_once_streaming_mpsc("hello", Vec::new(), None, event_tx)
            .await
            .expect("provider retry should recover the turn");

        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn ctf_completion_retries_actionable_work_without_looping_on_unchanged_state() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);
        let provider = Arc::new(GreetingProvider {
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        crate::todo::save_todos(
            &agent.session.id,
            &[crate::alphacode_task_types::TodoItem {
                id: "verify".into(),
                content: "Verify the challenge objective from local evidence".into(),
                status: "pending".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        agent
            .run_once_streaming_mpsc(
                "Continue the authorized CTF challenge",
                Vec::new(),
                None,
                event_tx,
            )
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    }

    /// Regression for the reported behaviour: a bug-bounty request whose model
    /// reply only restates the scope and asks setup questions used to end the
    /// turn - no tests, no recon, nothing executed. The security mission gate
    /// must re-prompt once so the model is told to keep executing permitted
    /// work instead of waiting on the operator.
    #[tokio::test]
    async fn security_mission_with_open_todos_is_continued_instead_of_stalling_on_questions() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);

        let provider = Arc::new(GreetingProvider {
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        // A named bug bounty program selects the security skill, which is what
        // marks this session as an active security mission.
        agent.active_skill = Some("bugbounty".to_string());
        crate::todo::save_todos(
            &agent.session.id,
            &[crate::alphacode_task_types::TodoItem {
                id: "recon".into(),
                content: "Map the in-scope surface and record the behaviour baseline".into(),
                status: "pending".into(),
                ..Default::default()
            }],
        )
        .unwrap();

        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        agent
            .run_once_streaming_mpsc(
                "start bugbounty hunting on this program",
                Vec::new(),
                None,
                event_tx,
            )
            .await
            .unwrap();

        // One call for the stalling reply, one continuation driven by the
        // security reminder. The unchanged todo list then bounds the loop, so
        // it must not keep going.
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            2,
            "an authorized security mission with actionable todos must not end on a setup question"
        );
        let continuation = agent
            .session
            .messages
            .iter()
            .filter_map(|message| {
                message.content.iter().find_map(|block| match block {
                    crate::alphacode_app_core::message::ContentBlock::Text { text, .. }
                        if text.contains("authorized security engagement") =>
                    {
                        Some(text.clone())
                    }
                    _ => None,
                })
            })
            .count();
        assert!(
            continuation >= 1,
            "the continuation must carry the security mission reminder"
        );
    }

    /// A provider that answers every turn with a greeting-shaped reply: a
    /// short intro, a bulleted capability list, and a closing question. That
    /// shape used to be misread as a stalled "menu of options" and forced into
    /// a second, unrequested turn; it must NOT be.
    #[derive(Clone)]
    struct GreetingProvider {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::alphacode_app_core::provider::Provider for GreetingProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let reply = "Hey! I'm ready to help.\n\nI can help with:\n\n\
• Reading and editing code\n\
• Running builds and tests\n\
• Web research\n\n\
What would you like to work on today?";
            Ok(Box::pin(tokio_stream::iter([
                Ok(StreamEvent::TextDelta(reply.to_string())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("stop".to_string()),
                }),
            ])))
        }

        fn name(&self) -> &str {
            "greeting-test"
        }

        fn model(&self) -> String {
            "greeting-test-model".to_string()
        }

        fn fork(&self) -> Arc<dyn crate::alphacode_app_core::provider::Provider> {
            Arc::new(self.clone())
        }
    }

    /// Regression: a fresh conversational turn ("hi") whose reply happens to
    /// contain a bulleted list and a closing question must end after exactly
    /// one provider call. The menu-of-options continuation is a *mid-task*
    /// recovery and must not fire when no tool has run.
    #[tokio::test]
    async fn fresh_turn_with_bulleted_question_is_not_force_continued() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);

        let provider = Arc::new(GreetingProvider {
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();

        agent
            .run_once_streaming_mpsc("hi", Vec::new(), None, event_tx)
            .await
            .expect("greeting turn should complete");

        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            1,
            "a fresh greeting turn must not be force-continued into a second model call"
        );
    }

    fn todo_item(id: &str, status: &str) -> crate::alphacode_task_types::TodoItem {
        crate::alphacode_task_types::TodoItem {
            id: id.to_string(),
            content: format!("todo {id}"),
            status: status.to_string(),
            priority: "medium".to_string(),
            ..Default::default()
        }
    }

    /// Rewind must roll the persisted todo state back with the transcript:
    /// work recorded by rewound-away turns must not survive for auto-poke to
    /// resurrect, and undo must restore the pre-rewind state exactly.
    #[tokio::test]
    async fn rewind_rolls_back_todo_state_and_undo_restores_it() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().expect("temporary AlphaCode home");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);

        let provider = Arc::new(GreetingProvider {
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = Agent::new(
            provider.clone(),
            crate::alphacode_app_core::tool::Registry::empty(),
        );
        let session_id = agent.session.id.clone();

        // Turn 1 starts from a single pending todo.
        crate::todo::save_todos(&session_id, &[todo_item("first", "pending")]).expect("seed todos");
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        agent
            .run_once_streaming_mpsc("start", Vec::new(), None, event_tx.clone())
            .await
            .expect("first turn");

        // The first turn's work completes "first" and plans "second"; the
        // second turn runs from that state, then completes "second" and
        // plans "third".
        crate::todo::save_todos(
            &session_id,
            &[
                todo_item("first", "completed"),
                todo_item("second", "pending"),
            ],
        )
        .expect("save turn 1 outcome");
        agent
            .run_once_streaming_mpsc("continue", Vec::new(), None, event_tx)
            .await
            .expect("second turn");
        crate::todo::save_todos(
            &session_id,
            &[
                todo_item("first", "completed"),
                todo_item("second", "completed"),
                todo_item("third", "pending"),
            ],
        )
        .expect("save turn 2 outcome");

        // Rewind to the very first message: the todo state must return to
        // what it was when the transcript held one visible message — the
        // single pending "first" — not keep the later turns' leftovers.
        agent.rewind_to_message(1).expect("rewind");
        let rolled_back = crate::todo::load_todos(&session_id).expect("load rolled back");
        assert_eq!(rolled_back.len(), 1);
        assert_eq!(rolled_back[0].id, "first");
        assert_eq!(rolled_back[0].status, "pending");

        // Undo restores the pre-rewind todo state exactly.
        agent.undo_rewind().expect("undo rewind");
        let restored = crate::todo::load_todos(&session_id).expect("load restored");
        assert_eq!(restored.len(), 3);
        assert_eq!(restored[2].id, "third");
        assert_eq!(restored[2].status, "pending");
    }

    fn tool_call(name: &str, input: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "toolu_test".to_string(),
            name: name.to_string(),
            input,
            intent: None,
            thought_signature: None,
        }
    }

    #[tokio::test]
    async fn streamed_recorder_preserves_execution_time_and_enforces_verified_completion() {
        use crate::alphacode_task_types::goal_contract::{
            CriterionCheck, EvidenceTier, GoalContract, SuccessCriterion,
        };
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let _restore_home = RestoreAlphacodeHome(previous_home);
        let provider = Arc::new(FailOnceProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            partial_text: None,
        });
        let mut agent = Agent::new(provider, crate::alphacode_app_core::tool::Registry::empty());
        let mut call = tool_call("bash", json!({"command": "verify"}));
        let mut contract = GoalContract::new("verify", vec![]);
        contract.success_criteria.push(SuccessCriterion {
            statement: "verification succeeded".into(),
            tier: EvidenceTier::Authoritative,
            check: CriterionCheck::ToolMetadata {
                tool_name: "bash".into(),
                input: call.input.clone(),
                metadata_pointer: "/process_exit_code".into(),
                expected: json!(0),
            },
        });
        let previous_metadata = json!({"process_exit_code": 0});
        contract.observe(
            &crate::alphacode_task_types::goal_contract::ToolObservation {
                tool_call_id: "earlier-check",
                tool_name: "bash",
                input: &call.input,
                metadata: Some(&previous_metadata),
                succeeded: true,
            },
        );
        assert!(contract.criterion_verified(0));
        agent.goal_contract = Some(contract);
        // UI labels may change between verification and a handoff/retry.
        // They must neither preserve stale evidence nor prevent a real pass.
        call.input["intent"] = json!("Retry verification");
        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
        agent
            .record_streamed_tool_outcome(
                &call,
                StreamedToolOutcome::Notice {
                    content: "Background handoff: process_exit_code=0".into(),
                    is_error: false,
                },
                0,
                None,
                &event_tx,
            )
            .await;
        assert!(!agent.goal_contract.as_ref().unwrap().is_terminal());
        assert!(!agent.goal_contract.as_ref().unwrap().criterion_verified(0));
        let _notice = event_rx.try_recv().unwrap();
        call.id = "actual-verification".into();
        agent
            .record_streamed_tool_result(
                &call,
                Ok(
                    crate::alphacode_tool_types::ToolOutput::new("unrelated stdout")
                        .with_metadata(json!({"process_exit_code": 0})),
                ),
                0,
                Some(Duration::from_millis(1234)),
                &event_tx,
            )
            .await;
        assert!(agent.goal_contract.as_ref().unwrap().is_terminal());
        assert!(
            agent
                .session
                .messages
                .iter()
                .any(|message| message.tool_duration_ms == Some(1234))
        );
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            ServerEvent::ToolDone { error: None, .. }
        ));
        assert!(agent.terminal_goal_rejection("functions.bash").is_some());
        assert!(agent.terminal_goal_rejection("read").is_none());
        assert_eq!(
            agent.goal_contract.as_ref().unwrap().criterion_evidence[0].tool_call_id,
            call.id
        );
    }

    #[test]
    fn reload_interrupted_bg_wait_is_non_error_and_resumable() {
        let tc = tool_call(
            "bg",
            json!({"action": "wait", "task_id": "bg-123", "max_wait_seconds": 300}),
        );

        let (message, is_error) = reload_interrupted_tool_result(&tc, 1.2);

        assert!(!is_error);
        assert!(message.contains("Resume the wait"));
        assert!(message.contains("\"task_id\":\"bg-123\""));
    }

    #[test]
    fn reload_interrupted_non_wait_tool_remains_error() {
        let tc = tool_call("bash", json!({"command": "sleep 10"}));

        let (message, is_error) = reload_interrupted_tool_result(&tc, 1.2);

        assert!(is_error);
        assert!(message.contains("interrupted by server reload"));
    }

    /// Reference O(n) full scan, preserving the original precedence: the
    /// `to=functions.` marker is checked before `+#+#`.
    fn find_wrap_marker_full(text: &str) -> Option<usize> {
        text.find("to=functions.").or_else(|| text.find("+#+#"))
    }

    /// Simulate streaming `full` in arbitrary deltas and assert the incremental
    /// scan finds the first marker position, matching a full rescan each step.
    fn assert_incremental_matches(full: &str, chunk: usize) {
        let mut acc = String::new();
        let mut incremental_hit: Option<usize> = None;
        let bytes = full.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let mut end = (i + chunk).min(bytes.len());
            while end < bytes.len() && !full.is_char_boundary(end) {
                end += 1;
            }
            let delta = &full[i..end];
            acc.push_str(delta);
            if incremental_hit.is_none() {
                incremental_hit = find_wrap_marker_incremental(&acc, delta.len());
            }
            i = end;
        }
        // The earliest of either marker in the full text.
        let fn_pos = full.find("to=functions.");
        let plus_pos = full.find("+#+#");
        let expected = match (fn_pos, plus_pos) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        assert_eq!(
            incremental_hit, expected,
            "incremental scan mismatch for {full:?} chunk={chunk}"
        );
    }

    #[test]
    fn wrap_marker_incremental_detects_markers_across_chunk_sizes() {
        let cases = [
            "plain answer with no marker at all",
            "answer then to=functions.foo({})",
            "answer then +#+# wrapped",
            "prefix +#+# and later to=functions.bar",
            "unicode 🔄 résumé then to=functions.baz",
            "",
            "to=functions.first",
            "+#+#",
        ];
        for case in cases {
            for chunk in [1usize, 2, 3, 5, 7, 100] {
                assert_incremental_matches(case, chunk);
            }
        }
    }

    #[test]
    fn wrap_marker_incremental_finds_marker_straddling_delta_boundary() {
        // Feed "to=functions." split right in the middle so the marker only
        // exists once both halves are appended; the overlap window must catch it.
        let mut acc = String::new();
        acc.push_str("answer to=fun");
        assert_eq!(
            find_wrap_marker_incremental(&acc, "answer to=fun".len()),
            None
        );
        acc.push_str("ctions.tool");
        let hit = find_wrap_marker_incremental(&acc, "ctions.tool".len());
        assert_eq!(hit, find_wrap_marker_full(&acc));
        assert_eq!(hit, Some("answer ".len()));
    }
}
