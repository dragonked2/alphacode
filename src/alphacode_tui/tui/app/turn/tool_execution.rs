//! Tool execution while preserving live terminal input and rendering.
use super::*;

pub(super) struct InteractiveToolContext<'a> {
    pub(super) terminal: &'a mut DefaultTerminal,
    pub(super) event_stream: &'a mut EventStream,
    pub(super) redraw_interval: &'a mut tokio::time::Interval,
    pub(super) status_spinner_renderer: &'a mut super::super::run_shell::StatusSpinnerRenderer,
    pub(super) assistant_message_id: Option<String>,
}

impl App {
    pub(super) async fn execute_interactive_tools(
        &mut self,
        tool_calls: &[ToolCall],
        sdk_tool_results: &mut std::collections::HashMap<String, (String, bool)>,
        context: InteractiveToolContext<'_>,
    ) -> Result<bool> {
        let InteractiveToolContext {
            terminal,
            event_stream,
            redraw_interval,
            status_spinner_renderer,
            assistant_message_id,
        } = context;
        let mut remaining_calls = tool_calls.iter();
        while let Some(tc) = remaining_calls.next() {
            self.status = ProcessingStatus::RunningTool(tc.name.clone());
            self.observe_tool_call(tc);
            if matches!(tc.name.as_str(), "memory") {
                crate::memory::set_state(
                    crate::alphacode_tui::tui::info_widget::MemoryState::Embedding,
                );
            }
            status_spinner_renderer.draw_full(self, terminal)?;

            let message_id = assistant_message_id
                .clone()
                .unwrap_or_else(|| self.session.id.clone());

            // Check if SDK already executed this tool
            if let Some((sdk_content, sdk_is_error)) = sdk_tool_results.remove(&tc.id) {
                // Use SDK result
                Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                    session_id: self.session.id.clone(),
                    message_id: message_id.clone(),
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

                // Update the tool's DisplayMessage with the output
                let display_output = if sdk_is_error
                    && !sdk_content.starts_with("Error:")
                    && !sdk_content.starts_with("error:")
                    && !sdk_content.starts_with("Failed:")
                {
                    format!("Error: {}", sdk_content)
                } else {
                    sdk_content.clone()
                };
                let _ = self.replace_latest_tool_display_message(&tc.id, None, display_output);

                self.observe_tool_result(tc, &sdk_content, sdk_is_error, None);
                self.note_tool_completed(tc, sdk_is_error);
                self.note_todo_gate_result(tc, &sdk_content, sdk_is_error);

                self.add_provider_message(Message {
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: tc.id.clone(),
                        content: sdk_content,
                        is_error: if sdk_is_error { Some(true) } else { None },
                    }],
                    timestamp: Some(chrono::Utc::now()),
                    tool_duration_ms: None,
                });
                self.session.add_message(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: tc.id.clone(),
                        content: String::new(), // Already added to messages above
                        is_error: if sdk_is_error { Some(true) } else { None },
                    }],
                );
                self.session.save()?;
                continue;
            }

            // Execute locally
            let ctx = ToolContext {
                session_id: self.session.id.clone(),
                message_id: message_id.clone(),
                tool_call_id: tc.id.clone(),
                working_dir: self.session.working_dir.as_deref().map(PathBuf::from),
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
            };

            Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                session_id: self.session.id.clone(),
                message_id: message_id.clone(),
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                status: ToolStatus::Running,
                intent: tc.intent.clone(),
                title: None,
            }));

            // Make tool execution non-blocking - poll in select! so we can handle input
            // Clone registry to avoid borrow issues
            let registry = self.registry.clone();
            let tool_name = tc.name.clone();
            let tool_input = tc.input.clone();
            let tool_start = Instant::now();
            let _tool_work = crate::logging::watchdog::begin_work("turn.tool");
            crate::logging::watchdog::set_detail(format!("tool={tool_name}"));
            let mut tool_future = std::pin::pin!(registry.execute(&tool_name, tool_input, ctx));

            // Subscribe to bus for subagent status updates
            let mut bus_receiver = Bus::global().subscribe();
            self.subagent_status = None; // Clear previous status
            self.set_batch_progress(None); // Clear previous batch progress

            let result = loop {
                tokio::select! {
                    biased;
                    // Handle keyboard input while tool executes
                    event = event_stream.next_live() => {
                        match event {
                            Some(Ok(Event::Key(key))) => {
                                self.update_copy_badge_key_event(key);
                                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                                    self.handle_turn_key_burst(key, event_stream);
                                    if self.cancel_requested {
                                        self.record_interrupted_tool_outputs(
                                            tc, remaining_calls.as_slice(), sdk_tool_results,
                                        )?;
                                        self.cancel_requested = false;
                                        self.interleave_message = None;
                                        self.pending_soft_interrupts.clear();
                                        self.pending_soft_interrupt_requests.clear();
                                        // Partial text+tool_calls were already saved
                                        // to the session before tool execution started.
                                        // Just preserve the visual streaming content.
                                        let ops = self.stream_buffer.flush();
                                        self.apply_stream_ops(ops);
                                        if !self.streaming.streaming_text.is_empty() {
                                            let content = self.take_streaming_text();
                                            let content = self.collapse_reasoning_for_commit(content);
                                            if !content.trim().is_empty() {
                                            self.push_display_message(DisplayMessage {
                                                role: "assistant".to_string(),
                                                content,
                                                tool_calls: Vec::new(),
                                                duration_secs: self.display_turn_duration_secs(),
                                                title: None,
                                                tool_data: None,
                                            });
                                            }
                                        }
                                        self.clear_streaming_render_state();
                                        self.stream_buffer.clear();
                                        self.streaming_tool_calls.clear();
                                        self.set_batch_progress(None);
                                        self.schedule_queued_dispatch_after_interrupt();
                                        self.push_display_message(DisplayMessage::system("Interrupted"));
                                        return Ok(false);
                                    }

                                    // Always redraw on keyboard events during
                                    // tool execution so scroll updates are
                                    // visible immediately.
                                    status_spinner_renderer.draw_full(self, terminal)?;
                                }
                            }
                            Some(Ok(Event::Paste(text))) => {
                                self.handle_paste(text);
                                status_spinner_renderer.draw_full(self, terminal)?;
                            }
                            Some(Ok(Event::Mouse(mouse))) => {
                                if !matches!(mouse.kind, MouseEventKind::Moved) {
                                    let _scroll_only = self.handle_mouse_event(mouse);
                                    // Always redraw on mouse events during
                                    // tool execution so scroll updates are
                                    // visible immediately.
                                    status_spinner_renderer.draw_full(self, terminal)?;
                                }
                            }
                            Some(Ok(Event::Resize(_, _))) => {
                                if self.should_redraw_after_resize() {
                                    status_spinner_renderer.draw_full(self, terminal)?;
                                }
                            }
                            _ => {}
                        }
                    }
                    // Listen for subagent/batch status updates
                    bus_event = bus_receiver.recv() => {
                        let mut needs_redraw = false;
                        match bus_event {
                            Ok(BusEvent::SubagentStatus(status)) => {
                                if status.session_id == self.session.id {
                                    let display = if let Some(model) = &status.model {
                                        format!("{} · {}", status.status, model)
                                    } else {
                                        status.status
                                    };
                                    self.subagent_status = Some(display);
                                    needs_redraw = true;
                                }
                            }
                            Ok(BusEvent::BatchProgress(progress)) => {
                                if progress.session_id == self.session.id {
                                    self.set_batch_progress(Some(progress));
                                    needs_redraw = true;
                                }
                            }
                            Ok(BusEvent::SidePanelUpdated(update)) => {
                                if update.session_id == self.session.id {
                                    self.set_side_panel_snapshot(update.snapshot);
                                    needs_redraw = true;
                                }
                            }
                            other => {
                                needs_redraw |= super::super::local::handle_bus_event(self, other);
                            }
                        }
                        if needs_redraw {
                            status_spinner_renderer.draw_full(self, terminal)?;
                        }
                    }
                    // Redraw periodically
                    _ = redraw_interval.tick() => {
                        let _ = self.flush_pending_resize_redraw();
                        status_spinner_renderer.draw_full(self, terminal)?;
                    }
                    // Poll tool execution
                    result = &mut tool_future => {
                        break result;
                    }
                }
            };

            self.subagent_status = None; // Clear status after tool completes
            self.set_batch_progress(None); // Clear batch progress after tool completes
            let tool_duration_ms = tool_start.elapsed().as_millis() as u64;
            let (output, is_error, tool_title) = match result {
                Ok(o) => {
                    Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                        session_id: self.session.id.clone(),
                        message_id: message_id.clone(),
                        tool_call_id: tc.id.clone(),
                        tool_name: tc.name.clone(),
                        status: ToolStatus::Completed,
                        intent: tc.intent.clone(),
                        title: o.title.clone(),
                    }));
                    (o.output, false, o.title)
                }
                Err(e) => {
                    let error_msg = if e.to_string().contains("timeout") {
                        format!("Tool timed out: {}", e)
                    } else if e.to_string().contains("permission")
                        || e.to_string().contains("denied")
                    {
                        format!("Permission denied: {}", e)
                    } else if e.to_string().contains("not found")
                        || e.to_string().contains("No such file")
                    {
                        format!("File not found: {}", e)
                    } else {
                        format!("Error: {}", e)
                    };
                    Bus::global().publish(BusEvent::ToolUpdated(ToolEvent {
                        session_id: self.session.id.clone(),
                        message_id: message_id.clone(),
                        tool_call_id: tc.id.clone(),
                        tool_name: tc.name.clone(),
                        status: ToolStatus::Error,
                        intent: tc.intent.clone(),
                        title: None,
                    }));
                    (error_msg, true, None)
                }
            };

            // Update the tool's DisplayMessage with the output
            let _ = self.replace_latest_tool_display_message(
                &tc.id,
                tool_title.clone(),
                output.clone(),
            );

            self.add_provider_message(Message::tool_result_with_duration(
                &tc.id,
                &output,
                is_error,
                Some(tool_duration_ms),
            ));
            self.session.add_message_with_duration(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: tc.id.clone(),
                    content: output.clone(),
                    is_error: if is_error { Some(true) } else { None },
                }],
                Some(tool_duration_ms),
            );
            self.observe_tool_result(tc, &output, is_error, tool_title.as_deref());
            self.note_tool_completed(tc, is_error);
            self.note_todo_gate_result(tc, &output, is_error);
            if let Err(e) = self.session.save() {
                crate::logging::warn(&format!("Failed to save session after tool result: {e}"));
            }
        }

        Ok(true)
    }
}
