use self::termination::{
    ContinuationBudget, ContinuationReason, DONE_LATCH_REASON, IndexedQueue, MAX_TURN_ITERATIONS,
    done_latch_force_break, iteration_cap_reason, partial_turn_text, turn_iteration_cap_reached,
};
use super::*;
use crate::alphacode_tool_core::ToolExecutionClass;
use crate::alphacode_tool_types::ToolOutput;
use crate::{terminal_eprintln as eprintln, terminal_print as print, terminal_println as println};

/// One spawned parallel tool execution: its original position in the batch,
/// the call itself, and the handle whose result carries execution timing.
type SpawnedToolCall = (
    usize,
    ToolCall,
    super::parallel_tools::OwnedToolTask<(Result<ToolOutput>, std::time::Duration)>,
);

/// One finished parallel tool execution, sorted back into original call order
/// before recording.
type CompletedToolCall = (usize, ToolCall, Result<ToolOutput>, std::time::Duration);

/// Everything `record_tool_result` needs to write one executed call's outcome
/// into history, telemetry, bus events, and goal-contract evaluation.
struct ToolResultRecording<'a> {
    tc: &'a ToolCall,
    result: Result<ToolOutput>,
    message_id: &'a str,
    print_output: bool,
    trace: bool,
    tool_results_dirty: &'a mut bool,
    tool_elapsed: std::time::Duration,
}

const STREAM_OUTPUT_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(24);
const STREAM_OUTPUT_FLUSH_BYTES: usize = 96;

/// A tool result resolved during pre-execution gates (validation error,
/// provider-supplied result, goal/done-latch refusal, repetition
/// short-circuit), held back so history entries land in call order:
/// recording it during prepare put it ahead of earlier cleared calls
/// that still had to execute. This is the headless port of the
/// streaming loop's indexed preflight queue.
struct QueuedToolResult {
    tool_use_id: String,
    content: String,
    is_error: Option<bool>,
}

/// Outcome of the pre-execution gates for one tool call.
enum PrepareToolCallOutcome {
    /// The call may proceed to execution.
    Cleared,
    /// A gate resolved a final ToolResult; queue it for recording in
    /// call order and do not execute.
    Blocked(QueuedToolResult),
    /// Blocked specifically by the done latch (tracked work complete).
    DoneLatchRejected(QueuedToolResult),
}

/// Blocked-call results awaiting their position in the batch.
type QueuedToolResults = IndexedQueue<QueuedToolResult>;

/// Batch tiny model deltas before writing to stdout. Flushing for every token
/// can turn a fast stream into hundreds of terminal system calls per second.
fn flush_stream_output(pending: &mut String, last_flush: &mut Instant) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    crate::terminal_print!("{}", pending);
    io::stdout().flush()?;
    pending.clear();
    *last_flush = Instant::now();
    Ok(())
}

impl Agent {
    /// Run turns until no more tool calls
    /// Maximum number of context-limit compaction retries before giving up.
    /// Long-lived sessions may cross several context windows as their saved
    /// task state grows, so keep recovery aligned with the continuation budget.
    pub(super) const MAX_CONTEXT_LIMIT_RETRIES: u32 = 8;
    // Preserve the task across several transient stream interruptions. The
    // checkpoint and progress accounting prevent this from becoming an
    // unbounded loop, while three attempts was too eager to surrender on
    // long-running work.
    pub(super) const MAX_INCOMPLETE_CONTINUATION_ATTEMPTS: u32 = 8;
    /// Retries allowed when the provider returns an empty response right after
    /// tool results. The counter is per turn-loop, so a genuinely finished
    /// agent still exits promptly.
    pub(crate) const MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS: u32 = 3;
    /// Interval (in tool iterations) between periodic session auto-saves.
    /// During long-running turns with many tool calls, this ensures progress
    /// is periodically persisted to disk so a crash loses at most this many
    /// tool results instead of the entire turn.
    pub(crate) const AUTO_SAVE_INTERVAL: u32 = 5;
    /// Maximum time between auto-saves, regardless of tool iteration count.
    /// This ensures progress is saved even during long-running single-tool
    /// operations (e.g., large file reads, image rendering).
    pub(crate) const AUTO_SAVE_INTERVAL_SECS: u64 = 60;
    /// Absolute context token ceiling before proactive compaction. Smaller
    /// provider windows retain the 85% safety trigger in `CompactionManager`.
    /// Must not sit below the free route's 256k working-set trigger: at
    /// 200k this ceiling pre-empted that trigger on every long turn, so the
    /// decided 256k working set was never actually reached. The manager's
    /// soft threshold is ORed in at the call site, so models with a lower
    /// configured trigger still compact at their own limit.
    pub(crate) const PROACTIVE_COMPACTION_TOKEN_LIMIT: usize = 256_000;

    pub(super) async fn run_turn(&mut self, print_output: bool) -> Result<String> {
        crate::alphacode_provider_core::request_audit::scope(
            self.session.id.clone(),
            self.run_turn_audited(print_output),
        )
        .await
    }

    async fn run_turn_audited(&mut self, print_output: bool) -> Result<String> {
        // Wrapper owns guard bookkeeping so EVERY exit of the body —
        // provider error, interrupt, early return, `?` — closes the turn.
        // Previously end_turn ran only on loop-break/halt paths, so an
        // error exit left turn_open set and the next record_turn_start
        // booked the whole idle gap as active elapsed.
        self.session_guard.record_turn_start();
        let _guard_turn = crate::session_guard::ActiveTurnGuard::new(&self.session.id);
        let result = self.run_turn_audited_body(print_output).await;
        self.session_guard.end_turn();
        result
    }

    async fn run_turn_audited_body(&mut self, print_output: bool) -> Result<String> {
        self.set_log_context();
        crate::session_metrics::record_turn(&self.session.id);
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
        // Reset the per-turn budget counters; see `run_turn_streaming_mpsc`.
        self.budget_enforcer
            .begin_turn(self.goal_contract.as_ref().map(|c| c.phase));
        // Baseline for the done latch: the todo list as this turn found it.
        // A list already fully completed here is an earlier turn's work and
        // must not latch this turn shut before it starts.
        self.note_todo_baseline();
        // Mark this session as actively streaming for presence UIs (e.g. the
        // macOS menu bar indicator). Cleared automatically on every exit path.
        let _streaming_guard = crate::session::StreamingGuard::new(self.session.id.clone());
        // Register this turn's cancel signal so session-level cancels reach
        // this in-flight turn even through stale control handles (issue #428).
        let _turn_cancel_guard = crate::turn_cancel_registry::register_active_turn(
            &self.session.id,
            self.graceful_shutdown.clone(),
        );

        let mut final_text = String::new();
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
        // by the configured provider retry budget so a permanently broken
        // provider cannot keep an autonomous session running forever.
        let mut provider_error_continuations = 0u32;
        let mut memory_context_queued = false;
        // Cache the static system prompt and tool definitions across turn-loop
        // iterations. Within a single user turn, the model receives tool results
        // and decides the next action — the system prompt and tool list never
        // change. Rebuilding them on every iteration wastes ~50ms of CPU and
        // produces identical bytes that the provider's KV cache already ignores.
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
            return Ok(halt.to_string());
        }
        let mut ctf_continuations = std::collections::HashSet::new();
        let mut iteration_count: u32 = 0;
        let mut done_latch_rejections: u32 = 0;
        // Shared continuation pool: every no-tool-call continuation
        // below charges this one budget (per-reason sub-caps plus a
        // total), so reasons cannot multiply each other's allowance.
        let mut continuation_budget = ContinuationBudget::new();
        let mut last_visible_text = String::new();
        let mut last_save_time = Instant::now();
        loop {
            self.session_guard.heartbeat();
            if let Some(halt) = self.session_guard.check_budget() {
                self.session_guard.set_stalled_reason(halt.to_string());
                self.session_guard.end_turn();
                self.session_guard.write_stall_report();
                final_text = partial_turn_text(&halt.to_string(), &last_visible_text);
                if print_output {
                    println!("\n[turn ended] {final_text}");
                }
                break;
            }
            iteration_count += 1;
            if turn_iteration_cap_reached(iteration_count) {
                logging::warn(&format!(
                    "Turn force-ended at the {MAX_TURN_ITERATIONS}-iteration soft cap"
                ));
                final_text = partial_turn_text(&iteration_cap_reason(), &last_visible_text);
                if print_output {
                    println!("\n[turn ended] {final_text}");
                }
                break;
            }
            // Periodic session auto-save: persist every N tool iterations so
            // a crash or power loss during a long turn loses at most N tool
            // results instead of the entire turn. This is critical for
            // sessions running for hours or days.
            if iteration_count > 1
                && iteration_count.is_multiple_of(Self::AUTO_SAVE_INTERVAL)
                && self.session.has_unpersisted_changes()
            {
                self.persist_session_best_effort("periodic auto-save");
                last_save_time = Instant::now();
            }
            // Time-based auto-save: ensure progress is saved even during
            // long-running single-tool operations.
            if last_save_time.elapsed() >= Duration::from_secs(Self::AUTO_SAVE_INTERVAL_SECS)
                && self.session.has_unpersisted_changes()
            {
                self.persist_session_best_effort("time-based auto-save");
                last_save_time = Instant::now();
            }
            // Proactive compaction: check context usage before each API call.
            // If we're above the threshold, trigger early compaction to avoid
            // hitting the hard context limit mid-turn. This prevents the
            // dreaded "context limit exceeded" error during critical work.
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
                if print_output {
                    let tokens_str = event
                        .pre_tokens
                        .map(|t| format!(" ({} tokens)", t))
                        .unwrap_or_default();
                    crate::terminal_println!(
                        "📦 Context compacted ({}){}",
                        event.trigger,
                        tokens_str
                    );
                }
            }

            // Keep the per-turn copy in sync with discovery and MCP changes.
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
            // Only rebuild memory prompt on fresh user turns (not every tool-result iteration)
            let memory_pending =
                self.build_memory_prompt_nonblocking_shared(&messages, &mut memory_context_queued);
            // Use split prompt for better caching - static content cached, dynamic not.
            // The tier is inferred from the latest user message; trivial greetings
            // get a compact identity prompt instead of the full task prompt.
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

            // Inject memory as a user message at the end (preserves cache prefix).
            // Only allocate the messages_with_memory Vec when memory is present;
            // otherwise use the Arc directly to avoid cloning every message.
            let mut messages_with_memory_buf: Option<Vec<Message>> = None;
            if let Some(memory) = memory_pending.as_ref() {
                let memory_count = memory.count.max(1);
                let age_ms = memory.computed_at.elapsed().as_millis() as u64;
                crate::memory::record_injected_prompt(&memory.prompt, memory_count, age_ms);
                self.record_memory_injection_in_session(memory);
                logging::info(&format!(
                    "Memory injected as message ({} chars)",
                    memory.prompt.len()
                ));
                let mut msgs = messages.iter().cloned().collect::<Vec<Message>>();
                let (memory_msg, _persisted) = self.prepare_memory_injection_message(memory);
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

            // Publish status for TUI to show during Task execution
            Bus::global().publish(BusEvent::SubagentStatus(SubagentStatus {
                session_id: self.session.id.clone(),
                status: "calling API".to_string(),
                model: Some(self.provider.model()),
            }));

            let stamped = crate::config::config()
                .features
                .message_timestamps
                .then(|| Message::with_timestamps(messages_with_memory));
            let send_messages = stamped.as_deref().unwrap_or(messages_with_memory);
            let prompt_has_recent_tool_result = Self::messages_end_with_tool_result(send_messages);
            let fresh_user_turn = !prompt_has_recent_tool_result
                && crate::message::ends_with_fresh_user_turn(send_messages);
            self.last_status_detail = None;
            let stream = match self
                .provider
                .complete_split(
                    send_messages,
                    tools,
                    &split_prompt.static_part,
                    request_dynamic_prompt.as_str(),
                    self.provider_session_id.as_deref(),
                )
                .await
            {
                Ok(stream) => stream,
                Err(e) => {
                    let err_text = super::response_recovery::provider_error_text_for_recovery(&e);
                    // Retry eligible transient failures within the turn budget.
                    // No output arrived, so the conversation can be reused.
                    if let Some(delay) = self.maybe_continue_after_provider_error(
                        &err_text,
                        &mut provider_error_continuations,
                    )? {
                        if delay > 0 {
                            logging::info(&format!(
                                "Provider retry scheduled in {delay}s (attempt {provider_error_continuations}/{})",
                                crate::alphacode_provider_core::retry::stream_max_attempts()
                            ));
                            tokio::select! {
                                biased;
                                _ = self.graceful_shutdown.notified() => return Err(super::TurnInterrupted.into()),
                                _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                            }
                        }
                        continue;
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
                        continue;
                    }
                    // Match the streaming loop: explain the final provider
                    // error instead of returning the raw payload.
                    self.persist_session_best_effort("failed provider request");
                    return Err(super::response_recovery::annotate_final_turn_error(
                        e, &err_text,
                    ));
                }
            };

            let provider_manages_tools = self.provider.handles_tools_internally();
            let stream = crate::alphacode_provider_core::turn_stream::guard_stream(
                stream,
                provider_manages_tools,
            );

            // The provider returned an owned stream, so the request transcript
            // copies are no longer needed while the response is consumed.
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
                vec![("mode", "blocking".to_string())],
            );

            Bus::global().publish(BusEvent::SubagentStatus(SubagentStatus {
                session_id: self.session.id.clone(),
                status: "streaming".to_string(),
                model: Some(self.provider.model()),
            }));

            let headless_stream::ReadStreamOutput {
                mut text_content,
                mut tool_calls,
                mut generated_image_contexts,
                usage_input,
                usage_output,
                usage_cache_read,
                usage_cache_creation,
                saw_message_end,
                stop_reason,
                mut sdk_tool_results,
                provider_name,
                store_reasoning_content,
                mut reasoning_content,
                reasoning_signature,
                openai_reasoning_items,
                mut openai_native_compaction,
                retry_after_compaction,
                retry_after_provider_error,
                mut pending_terminal_text,
                mut last_terminal_flush,
            } = self
                .read_headless_stream(
                    stream,
                    headless_stream::ReadStreamContext {
                        api_start,
                        trace,
                        provider_manages_tools,
                        context_limit_retries: &mut context_limit_retries,
                        provider_error_continuations: &mut provider_error_continuations,
                        print_output,
                    },
                )
                .await?;

            if retry_after_compaction {
                log_agent_provider_stream_lifecycle(
                    logging::LogLevel::Info,
                    self,
                    "retry_after_compaction",
                    api_start,
                    vec![("mode", "blocking".to_string())],
                );
                continue;
            }
            if retry_after_provider_error {
                log_agent_provider_stream_lifecycle(
                    logging::LogLevel::Info,
                    self,
                    "stream_error_auto_recovered",
                    api_start,
                    vec![("mode", "blocking".to_string())],
                );
                continue;
            }

            if print_output {
                flush_stream_output(&mut pending_terminal_text, &mut last_terminal_flush)?;
            }

            if self.is_graceful_shutdown() {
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

            // The stream has completed successfully only after MessageEnd.
            // `complete_split` returns a receiver before the HTTP request has
            // finished, so resetting retry state when
            // that receiver is merely opened hides later stream failures.
            if saw_message_end {
                context_limit_retries = 0;
                provider_error_continuations = 0;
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
                    ("mode", "blocking".to_string()),
                    ("saw_message_end", saw_message_end.to_string()),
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
            }

            if print_output
                && (usage_input.is_some()
                    || usage_output.is_some()
                    || usage_cache_read.is_some()
                    || usage_cache_creation.is_some())
            {
                let input = usage_input.unwrap_or(0);
                let output = usage_output.unwrap_or(0);
                let cache_read = usage_cache_read.unwrap_or(0);
                let cache_creation = usage_cache_creation.unwrap_or(0);
                let cache_str = if usage_cache_read.is_some() || usage_cache_creation.is_some() {
                    format!(
                        " cache_read: {} cache_write: {}",
                        cache_read, cache_creation
                    )
                } else {
                    String::new()
                };
                print!(
                    "\n[Tokens] upload: {} download: {}{}\n",
                    input, output, cache_str
                );
                io::stdout().flush()?;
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

            self.recover_text_wrapped_tool_call(&mut text_content, &mut tool_calls);

            let visible_text_is_empty = text_content.trim().is_empty();
            if !visible_text_is_empty {
                last_visible_text = text_content.clone();
            }

            // Add assistant message to history. Avoid persisting whitespace-only text as a
            // successful visible answer: some OpenRouter/Kimi tool continuations can finish
            // cleanly with only spaces despite non-zero output tokens. Persisting that makes the
            // UI look like the agent stopped after tools with no explanation.
            let mut content_blocks = Vec::new();
            if !text_content.is_empty() && !visible_text_is_empty {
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
            }

            // If stop_reason indicates truncation (e.g. max_tokens), discard tool calls
            // with null/empty inputs since they were likely truncated mid-generation.
            // This prevents executing broken tool calls and instead requests a continuation.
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

            // If no tool calls, we're done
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
                if continuation_budget.allows(ContinuationReason::EmptyPostTool)
                    && self.maybe_continue_empty_post_tool_response(
                        visible_text_is_empty,
                        prompt_has_recent_tool_result,
                        stop_reason.as_deref(),
                        &mut empty_post_tool_continuations,
                    )?
                {
                    continuation_budget.record(ContinuationReason::EmptyPostTool);
                    continue;
                }
                if continuation_budget.allows(ContinuationReason::Incomplete)
                    && self.maybe_continue_incomplete_response(
                        stop_reason.as_deref(),
                        &mut incomplete_continuations,
                    )?
                {
                    continuation_budget.record(ContinuationReason::Incomplete);
                    continue;
                }
                // A provider that reports stop_reason "tool_use" but delivers
                // no parseable call has stranded the turn the same way; the
                // streaming loop already rescues this — keep the loops in step.
                if continuation_budget.allows(ContinuationReason::Incomplete)
                    && self.maybe_continue_stranded_tool_use(
                        stop_reason.as_deref(),
                        &mut incomplete_continuations,
                    )?
                {
                    continuation_budget.record(ContinuationReason::Incomplete);
                    continue;
                }
                // A reply that says "Let me run X" and then stops has told the
                // user what it is about to do and done nothing. The turn is
                // over, so no tool can arrive later; ask for the call it
                // described instead of ending on a promise.
                if !visible_text_is_empty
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
                // A reply that reports its own work as partial or deferred
                // ("Status: PARTIAL", "next steps (not done): ...") and then
                // stops has not finished the task; push it to continue
                // instead of ending the turn at a checkpoint.
                if !visible_text_is_empty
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
                // A model-side refusal stop does not have to dead-end the turn.
                if let Some(mission) = open_mission
                    && !visible_text_is_empty
                    && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                    && continuation_budget.allows(ContinuationReason::OpenMission)
                    && self.continue_open_mission(mission, &mut ctf_continuations)?
                {
                    continuation_budget.record(ContinuationReason::OpenMission);
                    continue;
                }
                if !todo_gate_digest_delivered
                    && !self.is_graceful_shutdown()
                    && !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                    && continuation_budget.allows(ContinuationReason::TodoGateDigest)
                    && self.deliver_deferred_todo_gate_digest()
                {
                    continuation_budget.record(ContinuationReason::TodoGateDigest);
                    todo_gate_digest_delivered = true;
                    logging::info("Continuing once to address deferred TODO quality observations");
                    continue;
                }
                // Surface silent guardrail/refusal stops instead of returning
                // an empty final answer with no explanation.
                if let Some(notice) = Self::provider_guardrail_notice(
                    stop_reason.as_deref(),
                    visible_text_is_empty,
                    !reasoning_content.trim().is_empty(),
                ) {
                    logging::warn(&format!(
                        "{}: turn ended with no visible output (stop_reason={:?})",
                        Self::empty_turn_log_event(stop_reason.as_deref()),
                        stop_reason
                    ));
                    if print_output {
                        println!("\n[provider guardrail] {}", notice);
                    }
                    if text_content.trim().is_empty() {
                        text_content = format!("[provider guardrail] {}", notice);
                    } else {
                        // Non-empty text on a guardrail stop previously
                        // swallowed the notice outside print mode; attach it
                        // so server/TUI callers see why the turn ended.
                        text_content =
                            format!("{}\n\n[provider guardrail] {}", text_content, notice);
                    }
                }
                // Every continuation above declined: if the reply itself
                // describes unfinished work, the budget ran out — say so in
                // the returned text instead of ending silently.
                if !Self::is_guardrail_stop_reason(stop_reason.as_deref())
                    && !super::work_checkpoint::standalone_turn(&self.session.messages)
                    && let Some(notice) =
                        Self::work_remaining_notice(&text_content, self.session_work_remaining())
                {
                    logging::warn(
                        "Turn ended with work the reply described as unfinished; continuation budget exhausted",
                    );
                    if print_output {
                        println!("\n[turn ended] {}", notice);
                    }
                    text_content = format!("{}\n\n[turn ended] {}", text_content, notice);
                }
                logging::info("Turn complete - no tool calls, returning");
                if print_output {
                    println!();
                }
                final_text = text_content;
                break;
            }

            crate::logging::info_throttled_with("turn_tool_call_count", || {
                format!("Turn has {} tool calls to execute", tool_calls.len())
            });

            // If provider handles tools internally (like Claude Code CLI), only run native tools locally
            if self.provider.handles_tools_internally() {
                tool_calls.retain(|tc| ALPHACODE_NATIVE_TOOLS.contains(&tc.name.as_str()));
                if tool_calls.is_empty() {
                    if !generated_image_contexts.is_empty() {
                        for blocks in generated_image_contexts.drain(..) {
                            self.add_message(Role::User, blocks);
                        }
                        self.session.save()?;
                        logging::info(
                            "Continuing turn so model can inspect generated image visual context",
                        );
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
                    logging::info("Provider handles tools internally - task complete");
                    break;
                }
                logging::info("Provider handles tools internally - executing native tools locally");
            }

            // Execute tools and add results. All pre-execution gates run
            // sequentially here in original call order (input normalization,
            // validation, policy, SDK-executed results, goal contract, and
            // budgets are side-effectful checks), and only the surviving calls
            // reach execution. Blocked outcomes are queued with their batch
            // index and recorded interleaved with executed results, never
            // during prepare. Execution goes through parallel_tools:
            // consecutive read-only runs run concurrently (capped at
            // PARALLEL_READ_ONLY_CAP permits) while everything else stays
            // serial. Results are recorded in original call order regardless
            // of completion order, because some providers (Anthropic) are
            // stricter about result ordering matching call ordering.
            let mut tool_results_dirty = false;
            let message_id = assistant_message_id
                .clone()
                .unwrap_or_else(|| self.session.id.clone());

            let mut cleared_tool_calls: Vec<(usize, ToolCall)> =
                Vec::with_capacity(tool_calls.len());
            let mut queued_results = QueuedToolResults::default();
            for (index, mut tc) in tool_calls.into_iter().enumerate() {
                match self
                    .prepare_tool_call(
                        &mut tc,
                        &message_id,
                        print_output,
                        trace,
                        &mut tool_results_dirty,
                        &mut sdk_tool_results,
                    )
                    .await?
                {
                    PrepareToolCallOutcome::Cleared => cleared_tool_calls.push((index, tc)),
                    PrepareToolCallOutcome::DoneLatchRejected(queued) => {
                        done_latch_rejections += 1;
                        queued_results.push(index, queued);
                    }
                    PrepareToolCallOutcome::Blocked(queued) => {
                        queued_results.push(index, queued);
                    }
                }
            }

            if !cleared_tool_calls.is_empty() {
                let mut tool_classes: Vec<ToolExecutionClass> =
                    Vec::with_capacity(cleared_tool_calls.len());
                for (_, tc) in &cleared_tool_calls {
                    tool_classes.push(self.registry.execution_class_ref(&tc.name, &tc.input).await);
                }

                // Original batch indices ride through the plan, so a
                // queued blocked result can be flushed at its exact
                // position between executed results.
                let plan = super::parallel_tools::ExecutionPlan::build_indexed(
                    cleared_tool_calls.iter().map(|(index, tc)| (*index, tc)),
                    &tool_classes,
                );
                crate::logging::info(&format!(
                    "Tool execution plan: {} call(s) across {} run(s){}",
                    plan.total_calls(),
                    plan.runs.len(),
                    if plan.has_parallel_runs() {
                        ", includes parallel read-only runs"
                    } else {
                        ""
                    }
                ));

                for run in &plan.runs {
                    match run {
                        super::parallel_tools::Run::Parallel(pending) => {
                            // Per-session budget (plus the scaled process
                            // ceiling inside the acquire), so this
                            // session's breadth work neither starves nor
                            // is starved by other sessions/workers.
                            let semaphore = super::parallel_tools::session_read_only_semaphore(
                                &self.session.id,
                            );
                            let registry = self.registry.clone();
                            let session_id = self.session.id.clone();
                            let assistant_message_id = message_id.clone();
                            let model_name = self.provider.model();
                            let working_dir = self.working_dir().map(PathBuf::from);
                            let graceful_shutdown = self.graceful_shutdown.clone();
                            let stdin_tx = self.stdin_request_tx.clone();

                            let handles: Vec<SpawnedToolCall> = pending
                                .iter()
                                .map(|pt| {
                                    let sem = std::sync::Arc::clone(&semaphore);
                                    let reg = registry.clone();
                                    let sid = session_id.clone();
                                    let mid = assistant_message_id.clone();
                                    let model = model_name.clone();
                                    let wd = working_dir.clone();
                                    let gs = graceful_shutdown.clone();
                                    let stx = stdin_tx.clone();
                                    let call = pt.call.clone();
                                    let rejection = self.terminal_goal_rejection(&call.name);
                                    (
                                        pt.index,
                                        call.clone(),
                                        super::parallel_tools::OwnedToolTask::new(tokio::spawn(
                                            async move {
                                                if let Some(message) = rejection {
                                                    return (
                                                        Err(anyhow::anyhow!(message)),
                                                        Duration::ZERO,
                                                    );
                                                }
                                                let _permit =
                                                    super::parallel_tools::acquire_read_only_permits(
                                                        sem,
                                                    )
                                                    .await;
                                                let tool_start = std::time::Instant::now();
                                                crate::logging::info_throttled_with(
                                                    "tool_starting",
                                                    || {
                                                        format!(
                                                            "Tool starting (parallel): {}",
                                                            call.name
                                                        )
                                                    },
                                                );
                                                if trace {
                                                    eprintln!(
                                                        "[trace] tool_exec_start name={} id={}",
                                                        call.name, call.id
                                                    );
                                                }
                                                Bus::global().publish(BusEvent::ToolUpdated(
                                                    ToolEvent {
                                                        session_id: sid.clone(),
                                                        message_id: mid.clone(),
                                                        tool_call_id: call.id.clone(),
                                                        tool_name: call.name.clone(),
                                                        status: ToolStatus::Running,
                                                        intent: call.intent.clone(),
                                                        title: None,
                                                    },
                                                ));
                                                Bus::global().publish(BusEvent::SubagentStatus(
                                                    SubagentStatus {
                                                        session_id: sid.clone(),
                                                        status: format!("running {}", call.name),
                                                        model: Some(model),
                                                    },
                                                ));
                                                let ctx = ToolContext {
                                                    session_id: sid.clone(),
                                                    message_id: mid,
                                                    tool_call_id: call.id.clone(),
                                                    working_dir: wd,
                                                    stdin_request_tx: stx,
                                                    graceful_shutdown_signal: Some(gs),
                                                    execution_mode: ToolExecutionMode::AgentTurn,
                                                };
                                                let result = reg
                                                    .execute(&call.name, call.input.clone(), ctx)
                                                    .await;
                                                crate::telemetry::record_tool_call();
                                                let elapsed = tool_start.elapsed();
                                                crate::logging::info(&format!(
                                                    "Tool finished: {} in {:.2}s",
                                                    call.name,
                                                    elapsed.as_secs_f64()
                                                ));
                                                (result, elapsed)
                                            },
                                        )),
                                    )
                                })
                                .collect();

                            // Await every handle (tasks run concurrently even
                            // though these awaits are sequential), then record
                            // each result in the original call order. A
                            // panicked task is converted into a normal tool
                            // error so the model still receives a ToolResult,
                            // identically to a serial execution failure.
                            let mut completed: Vec<CompletedToolCall> =
                                Vec::with_capacity(handles.len());
                            for (idx, call, handle) in handles {
                                let (result, elapsed) = match handle.await {
                                    Ok((result, elapsed)) => (result, elapsed),
                                    Err(join_error) => (
                                        Err(anyhow::anyhow!("tool task failed: {join_error}")),
                                        std::time::Duration::ZERO,
                                    ),
                                };
                                completed.push((idx, call, result, elapsed));
                            }
                            completed.sort_by_key(|(idx, _, _, _)| *idx);

                            for (idx, tc, result, elapsed) in completed {
                                self.flush_queued_tool_results(&mut queued_results, idx);
                                self.record_tool_result(ToolResultRecording {
                                    tc: &tc,
                                    result,
                                    message_id: &message_id,
                                    print_output,
                                    trace,
                                    tool_results_dirty: &mut tool_results_dirty,
                                    tool_elapsed: elapsed,
                                })
                                .await?;
                            }
                        }
                        super::parallel_tools::Run::Serial(pending) => {
                            for pt in pending {
                                self.flush_queued_tool_results(&mut queued_results, pt.index);
                                self.execute_local_tool(
                                    &pt.call,
                                    &message_id,
                                    print_output,
                                    trace,
                                    &mut tool_results_dirty,
                                )
                                .await?;
                            }
                        }
                    }
                }
            }

            // Any blocked results after the last cleared call (or the
            // whole batch, when nothing cleared) land now, still in
            // call order.
            self.flush_queued_tool_results(&mut queued_results, usize::MAX);

            if tool_results_dirty {
                self.session.save()?;
            }

            if !generated_image_contexts.is_empty() {
                for blocks in generated_image_contexts.drain(..) {
                    self.add_message(Role::User, blocks);
                }
                self.session.save()?;
            }

            // Done-latch force-break: the tracked work is complete and
            // the model kept issuing action calls through two refusals.
            // Cleared calls above still executed and every call has a
            // recorded result, so history stays valid; the turn now
            // ends as a labelled partial instead of looping.
            if done_latch_force_break(done_latch_rejections) {
                logging::warn(&format!(
                    "Turn force-ended after {done_latch_rejections} done-latch rejections"
                ));
                final_text = partial_turn_text(DONE_LATCH_REASON, &last_visible_text);
                if print_output {
                    println!("\n[turn ended] {final_text}");
                }
                break;
            }

            if print_output {
                println!();
            } // Check for soft interrupts (e.g. Telegram messages) and inject them for the next turn
            let injected = self.inject_soft_interrupts();
            if !injected.is_empty() {
                let total_chars: usize = injected.iter().map(|item| item.content.len()).sum();
                logging::info(&format!(
                    "Soft interrupt injected into headless turn ({} message(s), {} chars)",
                    injected.len(),
                    total_chars
                ));
            }

            // Rate-limit protection: pace consecutive API calls within the
            // same turn — but only where it is actually needed. Free-pool
            // models are metered per-minute (~10 RPM); paid providers are
            // not, and the final iteration of a turn has no next request to
            // pace. The delay used to be unconditional, costing 500ms x N
            // iterations on every provider.
            if let Some(delay) =
                super::pacing::inter_call_delay(Some(self.provider.model().as_str()), true)
            {
                tokio::time::sleep(delay).await;
            }
        }

        self.session_guard.end_turn();
        Ok(final_text)
    }

    /// Record queued blocked-call results with index < `before_index`,
    /// in call order. Called before recording each executed outcome and
    /// once with `usize::MAX` after the batch, mirroring the streaming
    /// loop's preflight queue so mixed batches record in issued order.
    fn flush_queued_tool_results(&mut self, queued: &mut QueuedToolResults, before_index: usize) {
        for result in queued.drain_before(before_index) {
            self.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: result.tool_use_id,
                    content: result.content,
                    is_error: result.is_error,
                }],
            );
        }
    }

    /// Sequentially run all pre-execution gates for one tool call: input
    /// normalization, static validation, allow-list, SDK-executed results,
    /// goal-contract enforcement, and budget enforcement. Returns
    /// [`PrepareToolCallOutcome::Cleared`] when the call may proceed to
    /// execution; otherwise a gate resolved a final ToolResult for it
    /// (rejection, short-circuit) and the caller queues it for recording
    /// at the call's batch position, with done-latch refusals
    /// distinguished so the turn loop can force-end a model that keeps
    /// issuing action calls after its tracked work completed. This is the
    /// extraction of the per-call gate block that used to live inline in
    /// `run_turn`'s serial tool loop.
    async fn prepare_tool_call(
        &mut self,
        tc: &mut ToolCall,
        message_id: &str,
        print_output: bool,
        trace: bool,
        tool_results_dirty: &mut bool,
        sdk_tool_results: &mut std::collections::HashMap<String, (String, bool)>,
    ) -> Result<PrepareToolCallOutcome> {
        // Normalize provider quirks (stringified JSON, single-wrapped
        // array, bare URL, null/empty) *before* validation so a
        // recoverable httpflow/webfetch/browser call executes instead
        // of failing with "arguments must be a JSON object".
        tc.input = ToolCall::normalize_input_to_object(tc.input.clone());
        tc.refresh_intent_from_input();

        if let Some(error_msg) = tc.validation_error().or_else(|| {
            self.validate_tool_allowed(&tc.name)
                .err()
                .map(|error| error.to_string())
        }) {
            logging::warn(&error_msg);
            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.to_string(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Error,
                intent: tc.intent.clone(),
                title: None,
            }));
            if print_output {
                println!("\n  → {}", error_msg);
            }
            // Validation errors enter history like any other tool result,
            // so they get the same reinjection cap.
            let error_msg = cap_tool_content_for_history(&tc.name, error_msg);
            *tool_results_dirty = true;
            return Ok(PrepareToolCallOutcome::Blocked(QueuedToolResult {
                tool_use_id: tc.id.clone(),
                content: error_msg,
                is_error: Some(true),
            }));
        }

        if let Some(error_msg) = self.session_guard.refusal_for_call(&tc.name, &tc.input) {
            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.to_string(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Error,
                intent: tc.intent.clone(),
                title: None,
            }));
            *tool_results_dirty = true;
            return Ok(PrepareToolCallOutcome::Blocked(QueuedToolResult {
                tool_use_id: tc.id.clone(),
                content: cap_tool_content_for_history(&tc.name, error_msg),
                is_error: Some(true),
            }));
        }

        let is_native_tool = ALPHACODE_NATIVE_TOOLS.contains(&tc.name.as_str());

        // Check if SDK already executed this tool
        if let Some((sdk_content, sdk_is_error)) = sdk_tool_results.remove(&tc.id) {
            // For native tools, ignore SDK errors and execute locally
            if is_native_tool && sdk_is_error {
                if trace {
                    eprintln!(
                        "[trace] sdk_error_for_native_tool name={} id={}, executing locally",
                        tc.name, tc.id
                    );
                }
                // Fall through to local execution below
            } else {
                if trace {
                    eprintln!(
                        "[trace] using_sdk_result name={} id={} is_error={}",
                        tc.name, tc.id, sdk_is_error
                    );
                }
                if print_output {
                    print!("\n  → ");
                    let preview = if sdk_content.len() > 200 {
                        format!("{}...", crate::util::truncate_str(&sdk_content, 200))
                    } else {
                        sdk_content.clone()
                    };
                    println!("{}", preview.lines().next().unwrap_or("(done via SDK)"));
                }

                Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                    session_id: self.session.id.clone(),
                    message_id: message_id.to_string(),
                    tool_call_id: tc.id.clone(),
                    tool_name: tc.name.clone(),
                    status: if sdk_is_error {
                        ToolStatus::Error
                    } else {
                        ToolStatus::Completed
                    },
                    intent: tc.intent.clone(),
                    title: None,
                }));

                *tool_results_dirty = true;
                return Ok(PrepareToolCallOutcome::Blocked(QueuedToolResult {
                    tool_use_id: tc.id.clone(),
                    content: sdk_content,
                    is_error: if sdk_is_error { Some(true) } else { None },
                }));
            }
        }

        // SDK didn't execute this tool, run it locally
        if print_output {
            print!("\n  → ");
            io::stdout().flush()?;
        }

        if let Some(rejection_msg) = self.goal_tool_rejection(&tc.name) {
            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.to_string(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Error,
                intent: tc.intent.clone(),
                title: None,
            }));
            *tool_results_dirty = true;
            return Ok(PrepareToolCallOutcome::Blocked(QueuedToolResult {
                tool_use_id: tc.id.clone(),
                content: rejection_msg,
                is_error: Some(true),
            }));
        }

        // Done latch (mission-less turns): this turn's tracked work is
        // fully completed, so new action calls are refused — the final
        // summary is the only remaining move. Same recording shape as the
        // goal rejection above.
        if let Some(rejection_msg) = self.done_latch_rejection(&tc.name, Some(&tc.input)) {
            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.to_string(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Error,
                intent: tc.intent.clone(),
                title: None,
            }));
            *tool_results_dirty = true;
            return Ok(PrepareToolCallOutcome::DoneLatchRejected(
                QueuedToolResult {
                    tool_use_id: tc.id.clone(),
                    content: rejection_msg,
                    is_error: Some(true),
                },
            ));
        }

        // Repetition short-circuit: a substantially identical read-only
        // call already completed this turn; serve its recorded result
        // instead of re-executing it. Recorded as a normal (non-error)
        // result — the answer is real, it is just not paid for twice.
        if let Some(recorded) = self.repetition_short_circuit(tc).await {
            if trace {
                eprintln!(
                    "[trace] repetition_short_circuit name={} id={}",
                    tc.name, tc.id
                );
            }
            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.to_string(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Completed,
                intent: tc.intent.clone(),
                title: None,
            }));
            *tool_results_dirty = true;
            return Ok(PrepareToolCallOutcome::Blocked(QueuedToolResult {
                tool_use_id: tc.id.clone(),
                content: recorded,
                is_error: None,
            }));
        }

        Ok(PrepareToolCallOutcome::Cleared)
    }

    /// Prepare is done: build the ToolContext, publish the Running status, and
    /// execute one already-cleared tool call locally, then hand the result to
    /// `record_tool_result`. This is the extraction of the per-call execution
    /// block that used to live inline in `run_turn`'s serial tool loop.
    async fn execute_local_tool(
        &mut self,
        tc: &ToolCall,
        message_id: &str,
        print_output: bool,
        trace: bool,
        tool_results_dirty: &mut bool,
    ) -> Result<()> {
        // Preflight covers the whole batch. An earlier serial result may
        // have completed the goal since then, so recheck before execution.
        if let Some(message) = self.terminal_goal_rejection(&tc.name) {
            return self
                .record_tool_result(ToolResultRecording {
                    tc,
                    result: Err(anyhow::anyhow!(message)),
                    message_id,
                    print_output,
                    trace,
                    tool_results_dirty,
                    tool_elapsed: Duration::ZERO,
                })
                .await;
        }
        let tool_start = Instant::now();
        let ctx = ToolContext {
            session_id: self.session.id.clone(),
            message_id: message_id.to_string(),
            tool_call_id: tc.id.clone(),
            working_dir: self.working_dir().map(PathBuf::from),
            stdin_request_tx: self.stdin_request_tx.clone(),
            graceful_shutdown_signal: Some(self.graceful_shutdown.clone()),
            execution_mode: ToolExecutionMode::AgentTurn,
        };

        if trace {
            eprintln!("[trace] tool_exec_start name={} id={}", tc.name, tc.id);
        }
        Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
            session_id: self.session.id.clone(),
            message_id: message_id.to_string(),
            tool_call_id: tc.id.clone(),
            tool_name: tc.name.clone(),
            status: ToolStatus::Running,
            intent: tc.intent.clone(),
            title: None,
        }));

        // Tool names come from a small fixed set, so a static key
        // per known tool is not possible; throttle by a single
        // shared key instead — the paired "finished" line below
        // still carries exact timing for every call.
        crate::logging::info_throttled_with("tool_starting", || {
            format!("Tool starting: {}", tc.name)
        });

        // Publish status for TUI to show during Task execution
        Bus::global().publish(BusEvent::SubagentStatus(SubagentStatus {
            session_id: self.session.id.clone(),
            status: format!("running {}", tc.name),
            model: Some(self.provider.model()),
        }));

        // Headless preflight runs before the whole plan. An earlier parallel
        // group can repopulate the cache after that preflight.
        if self.budget_enforcer.has_completed_reads()
            && self.registry.execution_class_ref(&tc.name, &tc.input).await
                != ToolExecutionClass::ReadOnly
        {
            self.budget_enforcer.invalidate_completed_reads();
        }
        let result = self.registry.execute(&tc.name, tc.input.clone(), ctx).await;
        crate::telemetry::record_tool_call();
        self.unlock_tools_if_needed(&tc.name);
        let tool_elapsed = tool_start.elapsed();
        // The finish line carries the wall-clock timing, so it stays
        // unthrottled; the throttled start line above avoids the
        // paired duplicate when many tools fire in quick succession.
        logging::info(&format!(
            "Tool finished: {} in {:.2}s",
            tc.name,
            tool_elapsed.as_secs_f64()
        ));

        self.record_tool_result(ToolResultRecording {
            tc,
            result,
            message_id,
            print_output,
            trace,
            tool_results_dirty,
            tool_elapsed,
        })
        .await
    }

    /// Record one executed tool call's outcome into history, telemetry, bus
    /// events, and (on success) goal-contract evaluation. Shared by the serial
    /// (`execute_local_tool`) and parallel paths so every result is processed
    /// identically once, in the original call order.
    async fn record_tool_result(&mut self, recording: ToolResultRecording<'_>) -> Result<()> {
        let ToolResultRecording {
            tc,
            result,
            message_id,
            print_output,
            trace,
            tool_results_dirty,
            tool_elapsed,
        } = recording;
        match result {
            Ok(output) => {
                if let Some(refusal) =
                    self.session_guard
                        .record_tool_result(&tc.name, &tc.input, &output.output, true)
                {
                    logging::warn(&refusal);
                }
                // Record success in budget enforcer
                self.budget_enforcer.record_result(&tc.name, true);
                self.budget_enforcer
                    .record_recovery_success(&tc.name, &tc.input);
                crate::telemetry::waste_metrics::record_tool_call();

                let output = cap_tool_output_for_history(&tc.name, output);
                // Repetition cache: a read-only call's result, exactly as
                // it enters history, is this turn's recorded answer to
                // that question. An identical repeat is served from here
                // (see `repetition_short_circuit`) instead of re-executed.
                // A text-only replay cannot reconstruct image attachments.
                if output.images.is_empty()
                    && self.registry.execution_class_ref(&tc.name, &tc.input).await
                        == ToolExecutionClass::ReadOnly
                {
                    self.budget_enforcer.record_completed_call(
                        &tc.name,
                        &tc.input,
                        output.output.clone(),
                    );
                }
                // A todo write may have completed this turn's tracked
                // work; feed the done latch.
                if crate::alphacode_tool_types::resolve_tool_name(&tc.name) == "todo" {
                    self.refresh_todo_latch(output.metadata.as_ref());
                }
                Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                    session_id: self.session.id.clone(),
                    message_id: message_id.to_string(),
                    tool_call_id: tc.id.clone(),
                    tool_name: tc.name.clone(),
                    status: ToolStatus::Completed,
                    intent: tc.intent.clone(),
                    title: output.title.clone(),
                }));

                if trace {
                    eprintln!(
                        "[trace] tool_exec_done name={} id={}\n{}",
                        tc.name, tc.id, output.output
                    );
                }
                if print_output {
                    // Print a bounded preview that states how much was left
                    // out, instead of a single line that looks complete.
                    println!("{}", format_tool_output_preview(&output.output));
                }

                let reminder = self.evaluate_goal_tool_result(tc, Some(&output));
                let blocks = tool_output_to_content_blocks(tc.id.clone(), output);
                self.add_message_with_duration(
                    Role::User,
                    blocks,
                    Some(tool_elapsed.as_millis() as u64),
                );
                *tool_results_dirty = true;

                self.append_goal_reminder(reminder);
            }
            Err(e) => {
                let _ = self.session_guard.record_tool_result(
                    &tc.name,
                    &tc.input,
                    &e.to_string(),
                    false,
                );
                // Record failure in budget enforcer
                self.budget_enforcer.record_result(&tc.name, false);
                self.observe_goal_tool_result(tc, None);

                crate::telemetry::record_tool_failure();
                Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                    session_id: self.session.id.clone(),
                    message_id: message_id.to_string(),
                    tool_call_id: tc.id.clone(),
                    tool_name: tc.name.clone(),
                    status: ToolStatus::Error,
                    intent: tc.intent.clone(),
                    title: None,
                }));

                // Wrap with a tool-specific recovery hint before the
                // error enters history (see agent_facing_error).
                let error_msg = cap_tool_content_for_history(
                    &tc.name,
                    self.budget_enforcer.recovery_error(&tc.name, &tc.input, &e),
                );
                if trace {
                    eprintln!(
                        "[trace] tool_exec_error name={} id={} {}",
                        tc.name, tc.id, error_msg
                    );
                }
                if print_output {
                    println!("{}", error_msg);
                }
                self.add_message_with_duration(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: tc.id.clone(),
                        content: error_msg,
                        is_error: Some(true),
                    }],
                    Some(tool_elapsed.as_millis() as u64),
                );
                *tool_results_dirty = true;
            }
        }
        Ok(())
    }

    pub(super) fn messages_end_with_tool_result(messages: &[Message]) -> bool {
        for message in messages.iter().rev().take_while(|m| m.role == Role::User) {
            if message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
            {
                return true;
            }
            if !message.is_internal_system_reminder() {
                break;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_text(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    fn tool_result(id: &str, content: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: id.to_string(),
                content: content.to_string(),
                is_error: None,
            }],
            timestamp: None,
            tool_duration_ms: Some(1),
        }
    }

    #[test]
    fn messages_end_with_tool_result_detects_tool_continuation_context() {
        let messages = vec![
            user_text("tell me about the desktop application"),
            tool_result("functions.read:0", "desktop architecture docs"),
            tool_result("functions.alphagrep:4", "desktop source summary"),
        ];

        assert!(Agent::messages_end_with_tool_result(&messages));
    }

    #[test]
    fn messages_end_with_tool_result_allows_memory_after_tool_results() {
        let messages = vec![
            user_text("tell me about the desktop application"),
            tool_result("functions.read:0", "desktop architecture docs"),
            user_text("<system-reminder>Relevant memory</system-reminder>"),
        ];

        assert!(Agent::messages_end_with_tool_result(&messages));
    }

    #[test]
    fn messages_end_with_tool_result_ignores_plain_user_prompt() {
        let messages = vec![
            user_text("<system-reminder>Session context</system-reminder>"),
            tool_result("old", "previous work"),
            user_text("hello"),
            user_text("<system-reminder>Current context</system-reminder>"),
        ];

        assert!(!Agent::messages_end_with_tool_result(&messages));
    }

    #[test]
    fn messages_end_with_tool_result_requires_a_result_beneath_reminders() {
        let messages = vec![user_text(
            "<system-reminder>Session context</system-reminder>",
        )];
        assert!(!Agent::messages_end_with_tool_result(&messages));
    }
}

mod headless_stream;

pub(crate) mod termination;
