//! Ordered streamed-tool preflight, execution, and result persistence.
use super::*;

/// Outcome of one streamed tool batch for the turn loop.
pub(super) struct StreamedToolBatchOutcome {
    /// False when the batch ended the turn itself (server reload):
    /// the caller returns immediately.
    pub(super) continue_turn: bool,
    /// Calls refused by the done latch in this batch. The turn loop
    /// accumulates these across batches and force-ends the turn at
    /// the shared rejection bound, as the headless loop does.
    pub(super) done_latch_rejections: u32,
}

pub(super) struct ToolBatchContext<'a> {
    pub(super) event_tx: &'a mpsc::UnboundedSender<ServerEvent>,
    pub(super) trace: bool,
    pub(super) inline_output_tap: bool,
    pub(super) assistant_message_id: Option<String>,
}

/// A tool result resolved during preflight (validation error or
/// provider-supplied result), held back so history entries land in call
/// order: recording it immediately put it ahead of earlier calls that
/// still had to execute.
struct PreflightToolResult {
    index: usize,
    id: String,
    /// Tool name when a `ToolDone` event should accompany the history
    /// entry at flush time (validation errors); provider-supplied
    /// results already emitted theirs.
    done_name: Option<String>,
    content: String,
    is_error: Option<bool>,
}

impl Agent {
    /// Record queued preflight results with `index < before_index`, in
    /// call order. Called before recording each executed outcome and once
    /// with `usize::MAX` at the end, so the batch's history entries are
    /// always in the order the calls were issued.
    fn flush_preflight_tool_results(
        &mut self,
        queue: &mut std::collections::VecDeque<PreflightToolResult>,
        before_index: usize,
        event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ) {
        while queue
            .front()
            .is_some_and(|result| result.index < before_index)
        {
            let Some(result) = queue.pop_front() else {
                break;
            };
            if let Some(name) = result.done_name {
                let _ = event_tx.send(ServerEvent::ToolDone {
                    id: result.id.clone(),
                    name,
                    output: result.content.clone(),
                    error: Some(result.content.clone()),
                    metadata: None,
                });
            }
            self.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: result.id,
                    content: result.content,
                    is_error: result.is_error,
                }],
            );
        }
    }

    pub(super) async fn execute_streamed_tools(
        &mut self,
        mut tool_calls: Vec<ToolCall>,
        mut sdk_tool_results: std::collections::HashMap<String, (String, bool)>,
        context: ToolBatchContext<'_>,
    ) -> Result<StreamedToolBatchOutcome> {
        let ToolBatchContext {
            event_tx,
            trace,
            inline_output_tap,
            assistant_message_id,
        } = context;
        // Execute tools and add results
        // Match headless preflight. A todo completion in this response
        // applies to future responses, not sibling calls already submitted.
        // A reopened plan still releases a pre-existing latch immediately.
        let completed_before_batch = self.budget_enforcer.done_latched();
        let mut done_latch_rejections: u32 = 0;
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
        let mut remaining_indices = Vec::with_capacity(tool_count);
        let mut preflight_results: std::collections::VecDeque<PreflightToolResult> =
            std::collections::VecDeque::new();
        // First index skipped by an urgent interrupt, if one lands during
        // preflight. The prefix still executes and records in order; the
        // skipped suffix and the injected user text follow it.
        let mut urgent_from: Option<usize> = None;

        for (tool_index, tool_call) in tool_calls.iter_mut().enumerate().take(tool_count) {
            // === INJECTION POINT C (before): Check for urgent abort before each tool (except first) ===
            if tool_index > 0 && self.has_urgent_interrupt() {
                crate::telemetry::record_user_cancelled();
                // Do not inject yet: calls before this index have not
                // executed or recorded, and user text must not land ahead
                // of their results. Stop preflight here; the execution
                // phase runs the prefix, then the suffix is skipped and
                // the interrupt injected after it (below).
                urgent_from = Some(tool_index);
                break;
            }
            // Normalize before validation (see turn_loops.rs): stringified
            // JSON, wrapped arrays, bare URLs, null/empty all become objects
            // so recoverable calls execute instead of hitting validation.
            {
                let normalized = ToolCall::normalize_input_to_object(tool_call.input.take());
                tool_call.input = normalized;
                tool_call.refresh_intent_from_input();
            }
            let tc = &*tool_call;

            if let Some(error_msg) = tc.validation_error().or_else(|| {
                self.validate_tool_allowed(&tc.name)
                    .err()
                    .map(|error| error.to_string())
            }) {
                logging::warn(&error_msg);
                // Queue in call order (flushed interleaved with executed
                // results) and cap like any other history entry.
                preflight_results.push_back(PreflightToolResult {
                    index: tool_index,
                    id: tc.id.clone(),
                    done_name: Some(tc.name.clone()),
                    content: cap_tool_content_for_history(&tc.name, error_msg),
                    is_error: Some(true),
                });
                tool_results_dirty = true;
                continue;
            }

            if let Some(error_msg) = self.session_guard.refusal_for_call(&tc.name, &tc.input) {
                preflight_results.push_back(PreflightToolResult {
                    index: tool_index,
                    id: tc.id.clone(),
                    done_name: Some(tc.name.clone()),
                    content: cap_tool_content_for_history(&tc.name, error_msg),
                    is_error: Some(true),
                });
                tool_results_dirty = true;
                continue;
            }

            let is_native_tool = ALPHACODE_NATIVE_TOOLS.contains(&tc.name.as_str());

            if let Some((sdk_content, sdk_is_error)) = sdk_tool_results.remove(&tc.id) {
                // For native tools, ignore SDK errors and execute locally
                if !(is_native_tool && sdk_is_error) {
                    let sdk_content = cap_sdk_tool_content_for_history(&tc.name, sdk_content);
                    preflight_results.push_back(PreflightToolResult {
                        index: tool_index,
                        id: tc.id.clone(),
                        done_name: None,
                        content: sdk_content,
                        is_error: if sdk_is_error { Some(true) } else { None },
                    });
                    tool_results_dirty = true;

                    // NOTE: No injection here - wait for Point D after all tools

                    continue;
                }
                // Fall through to local execution for native tools with SDK errors
            }

            remaining_indices.push(tool_index);
        }

        // Build the execution plan. Read-only calls that sit next to each
        // other in the batch run concurrently (capped by
        // `PARALLEL_READ_ONLY_CAP`); everything else stays serialized in
        // its original order. This is the same partitioning the headless
        // turn loop uses, so both paths schedule a batch identically.
        let remaining_calls: Vec<_> = remaining_indices
            .into_iter()
            .map(|index| (index, &tool_calls[index]))
            .collect();
        let mut tool_classes: Vec<ToolExecutionClass> = Vec::with_capacity(remaining_calls.len());
        for &(_index, call) in &remaining_calls {
            tool_classes.push(
                self.registry
                    .execution_class_ref(&call.name, &call.input)
                    .await,
            );
        }
        let plan = super::super::parallel_tools::ExecutionPlan::build_indexed(
            remaining_calls.iter().copied(),
            &tool_classes,
        );
        if plan.has_parallel_runs() {
            crate::logging::info(&format!(
                "Tool execution plan: {} call(s) across {} run(s), includes parallel read-only runs",
                plan.total_calls(),
                plan.runs.len()
            ));
        }

        for run in &plan.runs {
            match run {
                super::super::parallel_tools::Run::Parallel(pending) => {
                    // Spawn every read-only call in this run concurrently,
                    // under this session's own permit budget (plus the
                    // scaled process ceiling inside the acquire).
                    let semaphore =
                        super::super::parallel_tools::session_read_only_semaphore(&self.session.id);
                    let mut handles: Vec<(
                        usize,
                        ToolCall,
                        super::super::parallel_tools::OwnedToolTask<
                            anyhow::Result<crate::alphacode_tool_types::ToolOutput>,
                        >,
                    )> = Vec::with_capacity(pending.len());
                    let mut early_outcomes = Vec::with_capacity(pending.len());
                    let mut execution_timings =
                        std::collections::HashMap::with_capacity(pending.len());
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
                        if completed_before_batch
                            && let Some(message) =
                                self.done_latch_rejection(&pt.call.name, Some(&pt.call.input))
                        {
                            done_latch_rejections += 1;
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
                        if let Some(recorded) = self.repetition_short_circuit(&pt.call).await {
                            early_outcomes.push((
                                pt.index,
                                pt.call.clone(),
                                StreamedToolOutcome::Notice {
                                    content: recorded,
                                    is_error: false,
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
                            super::super::parallel_tools::OwnedToolTask::new(tokio::spawn(
                                async move {
                                    let _permit =
                                        super::super::parallel_tools::acquire_read_only_permits(
                                            sem,
                                        )
                                        .await;
                                    crate::logging::info_throttled_with("tool_starting", || {
                                        format!("Tool starting (parallel): {}", tool_name)
                                    });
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
                            completed.push((index, call, StreamedToolOutcome::Executed(result)));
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
                        self.flush_preflight_tool_results(&mut preflight_results, index, event_tx);
                        let elapsed = execution_timings
                            .get(&index)
                            .and_then(|timing| timing.get())
                            .copied();
                        self.record_streamed_tool_outcome(&call, result, index, elapsed, event_tx)
                            .await;
                        tool_results_dirty = true;
                    }

                    if interrupted {
                        // Add results for any call that has not produced
                        // one yet, then exit the turn cleanly.
                        // Only this plan can be missing local results. Scan
                        // history once, keeping references into the plan so no
                        // message borrows survive the first history append.
                        let mut missing: std::collections::HashSet<&str> = remaining_calls
                            .iter()
                            .map(|(_, call)| call.id.as_str())
                            .collect();
                        for message in self.session.messages.iter().rev() {
                            for block in &message.content {
                                if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                                    missing.remove(tool_use_id.as_str());
                                }
                            }
                            if missing.is_empty() {
                                break;
                            }
                        }
                        for &(index, call) in &remaining_calls {
                            if !missing.remove(call.id.as_str()) {
                                continue;
                            }
                            self.flush_preflight_tool_results(
                                &mut preflight_results,
                                index,
                                event_tx,
                            );
                            self.add_message(
                                Role::User,
                                vec![ContentBlock::ToolResult {
                                    tool_use_id: call.id.clone(),
                                    content: "[Skipped - server reloading]".to_string(),
                                    is_error: Some(true),
                                }],
                            );
                        }
                        self.flush_preflight_tool_results(
                            &mut preflight_results,
                            usize::MAX,
                            event_tx,
                        );
                        self.session.save()?;
                        return Ok(StreamedToolBatchOutcome {
                            continue_turn: false,
                            done_latch_rejections,
                        });
                    }
                }
                super::super::parallel_tools::Run::Serial(pending) => {
                    for pt in pending {
                        self.flush_preflight_tool_results(
                            &mut preflight_results,
                            pt.index,
                            event_tx,
                        );
                        if let Some(message) = self.goal_tool_rejection(&pt.call.name) {
                            self.record_streamed_tool_outcome(
                                &pt.call,
                                StreamedToolOutcome::Notice {
                                    content: message,
                                    is_error: true,
                                },
                                pt.index,
                                None,
                                event_tx,
                            )
                            .await;
                            tool_results_dirty = true;
                            continue;
                        }
                        if completed_before_batch
                            && let Some(message) =
                                self.done_latch_rejection(&pt.call.name, Some(&pt.call.input))
                        {
                            done_latch_rejections += 1;
                            self.record_streamed_tool_outcome(
                                &pt.call,
                                StreamedToolOutcome::Notice {
                                    content: message,
                                    is_error: true,
                                },
                                pt.index,
                                None,
                                event_tx,
                            )
                            .await;
                            tool_results_dirty = true;
                            continue;
                        }
                        if let Some(recorded) = self.repetition_short_circuit(&pt.call).await {
                            self.record_streamed_tool_outcome(
                                &pt.call,
                                StreamedToolOutcome::Notice {
                                    content: recorded,
                                    is_error: false,
                                },
                                pt.index,
                                None,
                                event_tx,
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
                        let tool_handle = super::super::parallel_tools::OwnedToolTask::new(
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
                                event_tx,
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
                                event_tx,
                            )
                            .await;
                            // This branch returns immediately, so the dirty flag would
                            // never be read; persist directly. The single save below
                            // covers this message and the skipped-tool results
                            // together — saving twice wrote two journal lines for one
                            // batch.

                            // Add results for any remaining tools too
                            for &(index, remaining_tc) in &remaining_calls {
                                if index <= pt.index {
                                    continue;
                                }
                                self.flush_preflight_tool_results(
                                    &mut preflight_results,
                                    index,
                                    event_tx,
                                );
                                self.add_message(
                                    Role::User,
                                    vec![ContentBlock::ToolResult {
                                        tool_use_id: remaining_tc.id.clone(),
                                        content: "[Skipped - server reloading]".to_string(),
                                        is_error: Some(true),
                                    }],
                                );
                            }
                            self.flush_preflight_tool_results(
                                &mut preflight_results,
                                usize::MAX,
                                event_tx,
                            );
                            self.session.save()?;
                            return Ok(StreamedToolBatchOutcome {
                                continue_turn: false,
                                done_latch_rejections,
                            });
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
                                event_tx,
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

        self.flush_preflight_tool_results(&mut preflight_results, usize::MAX, event_tx);

        if let Some(urgent_from) = urgent_from {
            // The prefix has executed and recorded in call order; only now
            // skip the suffix and inject the user's urgent text, so no
            // user message lands between an assistant tool call and its
            // result.
            for skipped_tc in &tool_calls[urgent_from..] {
                self.add_message(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: skipped_tc.id.clone(),
                        content: "[Skipped: user interrupted]".to_string(),
                        is_error: Some(true),
                    }],
                );
            }
            let tools_remaining = tool_count - urgent_from;
            let injected = self.inject_soft_interrupts();
            if !injected.is_empty() {
                for event in Self::build_soft_interrupt_events(injected, "C", Some(tools_remaining))
                {
                    let _ = event_tx.send(event);
                }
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
            tool_results_dirty = true;
            self.persist_session_best_effort("streamed tool output");
        }

        if tool_results_dirty {
            self.session.save()?;
        }

        Ok(StreamedToolBatchOutcome {
            continue_turn: true,
            done_latch_rejections,
        })
    }
}
