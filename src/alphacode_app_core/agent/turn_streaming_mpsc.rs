use super::streamed_tool_results::StreamedToolOutcome;
use super::turn_loops::termination::{
    ContinuationBudget, ContinuationReason, DONE_LATCH_REASON, MAX_TURN_ITERATIONS,
    done_latch_force_break, iteration_cap_reason, partial_turn_text, turn_iteration_cap_reached,
};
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

/// Overall budget for opening a provider stream (auth, catalog, dedup and
/// admission-gate waits plus the response-header wait, across any internal
/// attempts the provider makes before returning a stream).
///
/// Deliberately generous and distinct from the retry policy: the admission
/// gate queue is unbounded, so queued swarm work can legitimately wait far
/// longer than one header budget. Four times the longest single provider
/// wait (header budget vs effort-scaled idle budget) plus ten minutes
/// bounds a truly wedged open without killing queued work. Override with
/// `ALPHACODE_STREAM_OPEN_DEADLINE_SECS` (0 disables).
fn stream_open_deadline() -> Option<Duration> {
    if let Ok(raw) = std::env::var("ALPHACODE_STREAM_OPEN_DEADLINE_SECS")
        && let Ok(secs) = raw.trim().parse::<u64>()
    {
        return (secs > 0).then(|| Duration::from_secs(secs));
    }
    let header_wait = Duration::from_secs(
        crate::config::config()
            .provider
            .stream_response_header_timeout_secs
            .max(1),
    );
    Some(compute_stream_open_deadline(
        header_wait,
        crate::alphacode_base::provider::max_stream_idle_timeout(),
    ))
}

fn compute_stream_open_deadline(header_wait: Duration, max_idle_wait: Duration) -> Duration {
    header_wait
        .max(max_idle_wait)
        .saturating_mul(4)
        .saturating_add(Duration::from_secs(600))
}

impl Agent {
    /// Keep long provider cooldowns cancellable and visible to remote stall
    /// guards without issuing a request before the provider's deadline.
    async fn wait_for_provider_retry_mpsc(
        &self,
        delay: u64,
        event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        let wait = tokio::time::sleep(Duration::from_secs(delay));
        tokio::pin!(wait);
        let mut keepalive = stream_keepalive_ticker();
        loop {
            tokio::select! {
                biased;
                _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                _ = &mut wait => return Ok(()),
                _ = keepalive.tick() => {
                    crate::alphacode_app_core::health::heartbeat("agent_loop");
                    send_stream_keepalive_mpsc(event_tx);
                }
            }
        }
    }
    /// End a force-stopped streaming turn with the same PARTIAL label
    /// the headless loop returns: streamed to the client as text and
    /// recorded as the final assistant message, so the stop is never
    /// mistaken for a clean completion in either surface. The model's
    /// last visible text is already in history, so the label stands
    /// alone instead of repeating it.
    fn end_turn_partial(&mut self, event_tx: &mpsc::UnboundedSender<ServerEvent>, reason: &str) {
        let text = partial_turn_text(reason, "");
        let _ = event_tx.send(ServerEvent::TextDelta {
            text: format!("\n\n{text}"),
        });
        self.add_message(
            Role::Assistant,
            vec![ContentBlock::Text {
                text,
                cache_control: None,
            }],
        );
        self.persist_session_best_effort("force-ended turn partial");
    }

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
        // Wrapper owns guard bookkeeping so EVERY exit of the body —
        // provider error, interrupt, early return, `?` — closes the turn
        // (see run_turn_audited in turn_loops.rs).
        self.session_guard.record_turn_start();
        let _guard_turn = crate::session_guard::ActiveTurnGuard::new(&self.session.id);
        let result = self.run_turn_streaming_mpsc_audited_body(event_tx).await;
        self.session_guard.end_turn();
        result
    }

    async fn run_turn_streaming_mpsc_audited_body(
        &mut self,
        event_tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        self.set_log_context();
        // Reset the advisory checkpoint counters for this turn.
        self.initialize_goal_contract();
        let mission = crate::mission::load(&self.session.id).ok().flatten();
        let objective = self
            .goal_contract
            .as_ref()
            .map(|contract| contract.objective.clone())
            .or_else(|| mission.as_ref().map(|mission| mission.objective.clone()))
            .or_else(|| super::prompting::latest_task_text(&self.session.messages))
            .unwrap_or_default();
        self.session_guard.set_objective(&objective);
        self.budget_enforcer
            .begin_turn(self.goal_contract.as_ref().map(|c| c.phase));
        // Baseline for the done latch, as in `run_turn_audited`.
        self.note_todo_baseline();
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
        let mut retried_empty_prompt = false;
        let mut announced_tool_continuations = 0u32;
        let mut deferred_work_continuations = 0u32;
        let mut todo_gate_digest_delivered = false;
        let mut security_report_corrections = 0u32;
        let mut hunt_gate_state = super::security_integration::HuntGateState::default();
        // Counter for retries scheduled after a transient provider / transport
        // error (5xx, 429 with rate-limit words, network EOF, ...). Bounded
        // by configured provider retry budget so a permanently
        // broken provider cannot keep an autonomous session running forever.
        let mut provider_error_continuations = 0u32;
        let mut memory_context_queued = false;
        // Cache static system prompt and tool definitions across turn-loop
        // iterations. Within a single user turn, the model receives tool results
        // and decides the next action — the system prompt and tool list never
        // change. Rebuilding them on every iteration wastes CPU and produces
        // identical bytes that the provider's KV cache already ignores.
        let mut node_stack_observed = false;
        let mut node_stack_scan = super::turn_execution::ObservedNodeStackScan::default();
        // A trivial greeting turn advertises zero tools and skips the
        // capability brief (mirroring compact context, where trivial
        // chat already selects no tools). Selection is per-turn and
        // `tool_definitions` is never called for it, so an empty set
        // cannot poison the locked snapshot for later real requests.
        // If the model still emits a tool call, the continuation check
        // below restores tools and the brief for the next iteration.
        let mut trivial_chat_turn =
            super::turn_execution::trivial_chat_without_tool_continuation(&self.session.messages);
        let mut turn_start_message_count = self.session.messages.len();
        let mut cached_static_prompt: Option<(
            std::sync::Arc<crate::prompt::SplitSystemPrompt>,
            crate::prompt::PromptTier,
        )> = None;
        let mut cached_tools: Option<Arc<Vec<ToolDefinition>>> = None;
        let mut cached_tool_tokens: Option<usize> = None;
        let mut cached_capability_names: Option<Vec<String>> = None;
        let mut cached_capability_brief: Option<String> = None;
        let mut cached_request_dynamic_prompt: Option<String> = None;
        let mut cached_kv_hashes = KvCacheStaticHashes::default();
        let open_mission = self.open_mission();
        if open_mission.is_some()
            && let Some(halt) = self.session_guard.check_long_run_route(
                &self.provider.model(),
                self.session.route_api_method.as_deref(),
            )
        {
            self.session_guard.set_stalled_reason(halt.to_string());
            self.session_guard.end_turn();
            self.session_guard.write_stall_report();
            self.end_turn_partial(&event_tx, &halt.to_string());
            return Ok(());
        }
        let mut ctf_continuations = std::collections::HashSet::new();
        let mut iteration_count: u32 = 0;
        let mut done_latch_rejections: u32 = 0;
        // Shared continuation pool, as in the headless loop: every
        // no-tool-call continuation charges this one budget.
        let mut continuation_budget = ContinuationBudget::new();
        let mut last_save_time = Instant::now();
        'turn: loop {
            self.session_guard.heartbeat();
            if let Some(halt) = self.session_guard.check_budget() {
                self.session_guard.set_stalled_reason(halt.to_string());
                self.session_guard.end_turn();
                self.session_guard.write_stall_report();
                self.end_turn_partial(&event_tx, &halt.to_string());
                break;
            }
            iteration_count += 1;
            // Iteration cap, shared with the headless loop: this is the
            // GUI/server/long-autonomous path, and without the cap a
            // plain task emitting tool calls had no internal stop.
            if turn_iteration_cap_reached(iteration_count) {
                logging::warn(&format!(
                    "Turn force-ended at the {MAX_TURN_ITERATIONS}-iteration soft cap"
                ));
                self.end_turn_partial(&event_tx, &iteration_cap_reason());
                break;
            }
            // Periodic session auto-save: persist every N tool iterations and
            // at most every AUTO_SAVE_INTERVAL_SECS otherwise, mirroring the
            // terminal loop — a crash during a long streaming turn loses at
            // most N tool results instead of the entire turn (critical for
            // sessions running for hours or days).
            if iteration_count > 1
                && iteration_count.is_multiple_of(Self::AUTO_SAVE_INTERVAL)
                && self.session.has_unpersisted_changes()
            {
                self.persist_session_best_effort("periodic auto-save");
                last_save_time = Instant::now();
            } else if last_save_time.elapsed() >= Duration::from_secs(Self::AUTO_SAVE_INTERVAL_SECS)
                && self.session.has_unpersisted_changes()
            {
                self.persist_session_best_effort("time-based auto-save");
                last_save_time = Instant::now();
            }
            // Proactive compaction: check context usage before each API
            // call. Above the threshold, compact early so the turn cannot
            // hit the hard context limit mid-work (long autonomous sessions
            // run entirely through this streaming path).
            if self.provider.uses_alphacode_compaction() {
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
                cached_tool_tokens = None;
                cached_capability_brief = None;
                cached_request_dynamic_prompt = None;
                node_stack_scan.reset();
                turn_start_message_count = self.session.messages.len();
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
                cached_tool_tokens = None;
                cached_capability_brief = None;
                cached_request_dynamic_prompt = None;
            }
            if trivial_chat_turn
                && self.session.messages
                    [turn_start_message_count.min(self.session.messages.len())..]
                    .iter()
                    .any(|message| {
                        message.content.iter().any(|block| {
                            matches!(
                                block,
                                ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
                            )
                        })
                    })
            {
                // A tool continuation is pending after all: restore the
                // full tool set and capability brief from here on.
                trivial_chat_turn = false;
                cached_tools = None;
                cached_tool_tokens = None;
                cached_capability_brief = None;
                cached_request_dynamic_prompt = None;
            }
            if !node_stack_observed && node_stack_scan.check(&self.session.messages) {
                node_stack_observed = true;
                cached_static_prompt = None;
                cached_tools = None;
                cached_tool_tokens = None;
                cached_capability_brief = None;
                cached_request_dynamic_prompt = None;
            }
            if cached_tools.is_none() {
                cached_capability_names = None;
            }
            if cached_capability_names.is_none() && !trivial_chat_turn {
                cached_capability_names = Some(self.session_capability_names().await);
            }
            let capability_names = cached_capability_names.as_deref().unwrap_or_default();
            if cached_tools.is_none() && trivial_chat_turn {
                cached_tools = Some(Arc::new(Vec::new()));
            }
            if cached_tools.is_none() {
                // Tool registry names and their policy-filtered capability
                // list are stable with this per-turn tool snapshot. Resolve
                // them once instead of taking the registry lock, cloning all
                // names and sorting them again for every provider iteration.
                let definitions = self.tool_definitions().await;
                let task =
                    super::prompting::latest_task_text(&self.session.messages).unwrap_or_default();
                let mut selected = if self.uses_compact_context() {
                    let query = super::prompting::adaptive_tool_query(&task, node_stack_observed);
                    let compact_definitions = self.compacted_tool_definitions(&definitions);
                    Arc::new(
                        super::turn_execution::context_adaptive_tools_with_compact_promotions(
                            &definitions,
                            &compact_definitions,
                            &query,
                            self.provider.context_window(),
                            &crate::tool::tool_help::promoted_tools(&self.session.id),
                        ),
                    )
                } else {
                    definitions
                };
                self.include_task_browser(&mut selected, &task).await;
                self.include_task_desktop(&mut selected, &task).await;
                super::turn_execution::retain_available_tool_definitions(
                    &mut selected,
                    capability_names,
                );
                cached_tools = Some(selected);
            }
            // `cached_tools` is always populated by the block above; the
            // empty fallback replaces a panic with a tool-less iteration
            // if that invariant is ever broken (W-18).
            let tools: &[ToolDefinition] = match cached_tools.as_deref() {
                Some(tools) => tools,
                None => &[],
            };
            let tool_tokens = *cached_tool_tokens
                .get_or_insert_with(|| ToolDefinition::aggregate_prompt_token_estimate(tools));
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
            let capability_brief = cached_capability_brief.get_or_insert_with(|| {
                if trivial_chat_turn {
                    String::new()
                } else {
                    crate::tool::capabilities::request_brief(
                        capability_names,
                        tools,
                        self.uses_compact_context(),
                        self.provider.handles_tools_internally(),
                    )
                }
            });
            // Stable-first: the capability brief (toolset-only)
            // precedes the volatile dynamic tail, canonically
            // framed — see `assemble_request_dynamic`.
            let request_dynamic_prompt = cached_request_dynamic_prompt.get_or_insert_with(|| {
                crate::prompt::assemble_request_dynamic(
                    capability_brief,
                    &split_prompt.dynamic_part,
                )
            });
            self.log_prompt_prefix_accounting(
                &split_prompt,
                tools,
                tool_tokens,
                prompt_tier,
                &messages,
                capability_brief,
            );

            // Check for client-side cache violations before memory injection.
            // Memory is an ephemeral suffix that changes each turn; tracking it would cause
            // false-positive violations every turn (prior turn's memory ≠ current history prefix).
            self.record_client_cache_request(&messages);

            // The session's derived transcript copy is deliberately kept:
            // releasing it here forced the next iteration to re-derive
            // every message body, defeating the active-tail cache. The
            // retained tail is exactly what the next snapshot clones.

            let mut ephemeral_signature_messages = Vec::new();

            // Inject memory as a user message at the end (preserves cache prefix).
            // Only allocate the messages_with_memory Vec when memory is present;
            // otherwise use the Arc directly to avoid cloning every message.
            let mut messages_with_memory_buf: Option<Vec<Message>> = None;
            let mut cache_signature_messages: Option<Vec<Message>> = None;
            let mut persisted_memory_injected = false;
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
                } else if crate::config::config().features.message_timestamps {
                    // Timestamps change the signature input, so retain a separate
                    // timestamped copy only for this uncommon configuration.
                    let mut csig = Message::with_timestamps(&messages);
                    csig.push(memory_msg.clone());
                    cache_signature_messages = Some(csig);
                    persisted_memory_injected = true;
                } else {
                    // Without timestamps the provider-facing request already is
                    // the cache-signature input; avoid cloning the whole history.
                    persisted_memory_injected = true;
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
            let fresh_user_turn = !prompt_has_recent_tool_result
                && crate::message::ends_with_fresh_user_turn(send_messages);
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
                let csig_ref =
                    cache_signature_messages
                        .as_deref()
                        .unwrap_or(if persisted_memory_injected {
                            messages_with_memory
                        } else {
                            &messages
                        });
                // Tools/system hashes are cached by Arc identity; only a
                // changed tool set or static prompt re-serializes them.
                let tools_hash_and_len = match cached_tools.as_ref() {
                    Some(tools_arc) => cached_kv_hashes.tools_hash_and_len(tools_arc),
                    None => stable_json_hash_and_len(tools),
                };
                let system_hash_and_chars = cached_kv_hashes.system_hash_and_chars(&split_prompt);
                kv_cache_request_event(
                    csig_ref,
                    tools,
                    tools_hash_and_len,
                    system_hash_and_chars,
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
                let open_deadline = stream_open_deadline();
                let mut open_deadline_sleep = std::pin::pin!(async move {
                    match open_deadline {
                        Some(deadline) => tokio::time::sleep(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                });
                let mut complete_future = std::pin::pin!(provider.complete_split(
                    send_messages,
                    tools,
                    &split_prompt.static_part,
                    request_dynamic_prompt.as_str(),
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
                        _ = &mut open_deadline_sleep => {
                            // The open wedged somewhere before a stream
                            // existed (auth/catalog/dedup/gate/header), past
                            // a budget sized to outlast legitimate queueing.
                            // Fail with a clear, retryable-shaped error
                            // instead of hanging the turn forever.
                            let secs = open_deadline.map_or(0, |deadline| deadline.as_secs());
                            logging::warn(&format!(
                                "Provider stream did not open within {secs}s; aborting turn"
                            ));
                            return Err(anyhow::anyhow!(
                                "Provider stream did not open within {secs} seconds \
                                 (auth/catalog/admission/header wait exceeded the \
                                 stream-open deadline; set \
                                 ALPHACODE_STREAM_OPEN_DEADLINE_SECS to adjust)"
                            ));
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
                                            let _ = event_tx.send(ServerEvent::StatusDetail {
                                                detail: format!("Provider cooldown: waiting {delay}s before automatically resuming this task. Cancel to stop."),
                                            });
                                            logging::info(&format!("Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})", crate::alphacode_provider_core::retry::stream_max_attempts()));
                                            self.wait_for_provider_retry_mpsc(delay, &event_tx).await?;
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
                                    self.persist_session_best_effort("failed provider request");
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
            let stream = crate::alphacode_provider_core::turn_stream::guard_stream(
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

            if logging::logging_enabled() {
                logging::info(&format!(
                    "API stream opened in {:.2}s",
                    api_start.elapsed().as_secs_f64()
                ));
            }
            log_agent_provider_stream_lifecycle(
                logging::LogLevel::Info,
                self,
                "stream_opened",
                api_start,
                vec![("mode", "mpsc".to_string())],
            );

            let event_stream::ReadStreamOutput {
                mut text_content,
                mut tool_calls,
                mut generated_image_contexts,
                usage_input,
                usage_output,
                usage_cache_read,
                usage_cache_creation,
                saw_message_end,
                stop_reason,
                sdk_tool_results,
                provider_name,
                store_reasoning_content,
                mut reasoning_content,
                reasoning_signature,
                openai_reasoning_items,
                mut openai_native_compaction,
                retry_after_compaction,
                retry_after_provider_error,
                inline_output_tap,
                mut tool_id_to_name,
            } = self
                .read_event_stream(
                    stream,
                    event_stream::ReadStreamContext {
                        api_start,
                        provider_manages_tools,
                        context_limit_retries: &mut context_limit_retries,
                        provider_error_continuations: &mut provider_error_continuations,
                        event_tx: &event_tx,
                    },
                )
                .await?;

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

            // Receiving a stream handle is not a successful connection: only
            // a completed response replenishes the consecutive-failure budget.
            provider_error_continuations = 0;
            context_limit_retries = 0;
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
                self.session_guard.record_usage(
                    usage_input.unwrap_or(0),
                    usage_output.unwrap_or(0),
                    usage_cache_read.unwrap_or(0),
                    usage_cache_creation.unwrap_or(0),
                );
                self.session_guard.heartbeat();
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
            if !text_content.trim().is_empty() {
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
                    thought_signature: tc.thought_signature.clone(),
                });
            }

            if saw_message_end
                && content_blocks.is_empty()
                && reasoning_content.trim().is_empty()
                && openai_reasoning_items.is_empty()
                && generated_image_contexts.is_empty()
                && openai_native_compaction.is_none()
                && !self.is_graceful_shutdown()
                && continuation_budget.allows(ContinuationReason::EmptyPromptRetry)
                && Self::retry_empty_user_reply(
                    fresh_user_turn,
                    provider_manages_tools,
                    stop_reason.as_deref(),
                    &mut retried_empty_prompt,
                )
            {
                continuation_budget.record(ContinuationReason::EmptyPromptRetry);
                continue;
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
                    && continuation_budget.allows(ContinuationReason::SecurityReport)
                    && self.continue_unverified_security_report(
                        &mut security_report_corrections,
                        &mut hunt_gate_state,
                    )?
                {
                    continuation_budget.record(ContinuationReason::SecurityReport);
                    continue;
                }
                // Retry transient empty responses (dropped/empty upstream
                // streams) before surfacing anything, matching the
                // non-streaming loop's recovery behavior (issue #672).
                if saw_message_end
                    && !self.is_graceful_shutdown()
                    && continuation_budget.allows(ContinuationReason::EmptyPostTool)
                    && self.maybe_continue_empty_post_tool_response(
                        text_content.trim().is_empty(),
                        prompt_has_recent_tool_result,
                        stop_reason.as_deref(),
                        &mut empty_post_tool_continuations,
                    )?
                {
                    continuation_budget.record(ContinuationReason::EmptyPostTool);
                    continue;
                }
                // A model-side refusal stop does not have to dead-end the turn.
                match self.handle_streaming_no_tool_calls(
                    stop_reason.as_deref(),
                    &mut incomplete_continuations,
                    &mut continuation_budget,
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
                            && continuation_budget.allows(ContinuationReason::AnnouncedToolCall)
                            && self.maybe_continue_announced_tool_call(
                                &text_content,
                                &mut announced_tool_continuations,
                            )?
                        {
                            continuation_budget.record(ContinuationReason::AnnouncedToolCall);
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
                            && continuation_budget.allows(ContinuationReason::DeferredWork)
                            && self.maybe_continue_deferred_work(
                                &text_content,
                                &mut deferred_work_continuations,
                            )?
                        {
                            continuation_budget.record(ContinuationReason::DeferredWork);
                            continue;
                        }
                        if let Some(mission) = open_mission
                            && saw_message_end
                            && !text_content.trim().is_empty()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && continuation_budget.allows(ContinuationReason::OpenMission)
                            && self.continue_open_mission(mission, &mut ctf_continuations)?
                        {
                            continuation_budget.record(ContinuationReason::OpenMission);
                            continue;
                        }
                        if saw_message_end
                            && !self.is_graceful_shutdown()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && !todo_gate_digest_delivered
                            && continuation_budget.allows(ContinuationReason::TodoGateDigest)
                            && self.deliver_deferred_todo_gate_digest()
                        {
                            continuation_budget.record(ContinuationReason::TodoGateDigest);
                            todo_gate_digest_delivered = true;
                            logging::info(
                                "Continuing once to address deferred TODO quality observations",
                            );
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
                            let transient_empty =
                                !Self::is_guardrail_stop_reason(stop_reason.as_deref());
                            let _ = event_tx.send(ServerEvent::ProviderGuardrail {
                                stop_reason: stop_reason.clone(),
                                message: notice,
                                transient_empty,
                            });
                        }
                        // Every continuation above declined: if the reply
                        // itself describes unfinished work, the continuation
                        // budget ran out — tell the user instead of ending
                        // silently at the checkpoint.
                        if saw_message_end
                            && !self.is_graceful_shutdown()
                            && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                            && !super::work_checkpoint::standalone_turn(&self.session.messages)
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
                    if !todo_gate_digest_delivered
                        && !self.is_graceful_shutdown()
                        && continuation_budget.allows(ContinuationReason::TodoGateDigest)
                        && self.deliver_deferred_todo_gate_digest()
                    {
                        continuation_budget.record(ContinuationReason::TodoGateDigest);
                        todo_gate_digest_delivered = true;
                        logging::info(
                            "Continuing once to address deferred TODO quality observations",
                        );
                        continue;
                    }
                    break;
                }
            }

            let batch = self
                .execute_streamed_tools(
                    tool_calls,
                    sdk_tool_results,
                    tool_batch::ToolBatchContext {
                        event_tx: &event_tx,
                        trace,
                        inline_output_tap,
                        assistant_message_id,
                    },
                )
                .await?;
            if !batch.continue_turn {
                return Ok(());
            }
            done_latch_rejections += batch.done_latch_rejections;

            if !generated_image_contexts.is_empty() {
                for blocks in generated_image_contexts.drain(..) {
                    self.add_message(Role::User, blocks);
                }
                self.session.save()?;
            }

            // Done-latch force-break, shared with the headless loop:
            // the tracked work is complete and the model kept issuing
            // action calls through two refusals. Every call already has
            // a recorded result, so history stays valid; the turn ends
            // as a labelled partial instead of looping on rejections.
            if done_latch_force_break(done_latch_rejections) {
                logging::warn(&format!(
                    "Turn force-ended after {done_latch_rejections} done-latch rejections"
                ));
                self.end_turn_partial(&event_tx, DONE_LATCH_REASON);
                break;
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
        self.session_guard.end_turn();
        Ok(())
    }
}
#[cfg(test)]
mod tests;

mod event_stream;

mod tool_batch;
