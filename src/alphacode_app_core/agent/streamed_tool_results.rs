//! Recording of tool results produced by the streaming turn loop.
//!
//! The streaming path can execute a batch of tool calls either serially or
//! concurrently (see `super::parallel_tools`). Both paths funnel their
//! outcome through [`Agent::record_streamed_tool_result`] so the history
//! entry, the `ToolDone` event, and the side-pane image payload stay
//! identical no matter how the call was scheduled.

use super::*;
use crate::alphacode_app_core::protocol::ServerEvent;
use crate::alphacode_message_types::{ContentBlock, Role};

pub(super) enum StreamedToolOutcome {
    Executed(anyhow::Result<crate::alphacode_tool_types::ToolOutput>),
    Notice { content: String, is_error: bool },
}

impl Agent {
    /// Record ordered batch outcomes without presenting a handoff or reload
    /// notice as an executed tool's success/failure or goal evidence.
    pub(super) async fn record_streamed_tool_outcome(
        &mut self,
        call: &ToolCall,
        outcome: StreamedToolOutcome,
        index: usize,
        elapsed: Option<std::time::Duration>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<ServerEvent>,
    ) {
        match outcome {
            StreamedToolOutcome::Executed(result) => {
                self.record_streamed_tool_result(call, result, index, elapsed, event_tx)
                    .await;
            }
            StreamedToolOutcome::Notice { content, is_error } => {
                // Notices enter history as tool results, so they get the
                // same cap as executed output.
                let content = cap_tool_content_for_history(&call.name, content);
                self.invalidate_goal_tool_result(call);
                let _ = event_tx.send(ServerEvent::ToolDone {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    output: content.clone(),
                    error: is_error.then(|| content.clone()),
                    metadata: None,
                });
                self.add_message_with_duration(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: call.id.clone(),
                        content,
                        is_error: is_error.then_some(true),
                    }],
                    elapsed.map(|elapsed| elapsed.as_millis() as u64),
                );
            }
        }
    }

    /// Record the outcome of a single tool call that ran inside the
    /// streaming turn loop.
    ///
    /// This mirrors the serial execution path: the output is capped for
    /// history, a `ToolDone` event is emitted, side-pane images are
    /// extracted for image-producing tools, and the result is appended to
    /// the conversation history as a `ToolResult` block.
    /// `index` is the position of the call inside the current batch and is
    /// used only for logging/diagnostics. `tool_elapsed` is measured by the
    /// executor; omit it when unavailable instead of timing result recording.
    pub(crate) async fn record_streamed_tool_result(
        &mut self,
        call: &ToolCall,
        result: anyhow::Result<crate::alphacode_tool_types::ToolOutput>,
        index: usize,
        tool_elapsed: Option<std::time::Duration>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<ServerEvent>,
    ) {
        match result {
            Ok(output) => {
                let _ = self.session_guard.record_tool_result(
                    &call.name,
                    &call.input,
                    &output.output,
                    true,
                );
                self.budget_enforcer.record_result(&call.name, true);
                self.budget_enforcer
                    .record_recovery_success(&call.name, &call.input);
                let mut output = cap_tool_output_for_history(&call.name, output);
                // Repetition cache + done latch, mirroring the serial
                // path's `record_tool_result`: read-only results are this
                // turn's recorded answers, and a todo write may have
                // completed the turn's tracked work.
                // A text-only replay cannot reconstruct image attachments.
                if output.images.is_empty()
                    && self
                        .registry
                        .execution_class_ref(&call.name, &call.input)
                        .await
                        == crate::alphacode_tool_core::ToolExecutionClass::ReadOnly
                {
                    self.budget_enforcer.record_completed_call(
                        &call.name,
                        &call.input,
                        output.output.clone(),
                    );
                }
                if crate::alphacode_tool_types::resolve_tool_name(&call.name) == "todo" {
                    self.refresh_todo_latch(output.metadata.as_ref());
                }
                // Verification-budget advisory: an identical repeat of a
                // successful call carries a "treat as verified" note.
                if let Some(note) =
                    self.budget_enforcer
                        .success_note(&call.name, &call.input, &output.output)
                {
                    output.output.push_str("\n\n");
                    output.output.push_str(&note);
                }
                let _ = event_tx.send(ServerEvent::ToolDone {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    output: output.output.clone(),
                    error: None,
                    metadata: output.metadata.clone(),
                });

                let side_pane_images =
                    tool_output_side_pane_images(&call.id, &call.name, &call.input, &output);
                if !side_pane_images.is_empty() {
                    logging::info(&format!(
                        "SidePaneImages: emitting {} image(s) from tool '{}' (session={})",
                        side_pane_images.len(),
                        call.name,
                        self.session.id
                    ));
                    let _ = event_tx.send(ServerEvent::SidePaneImages {
                        session_id: self.session.id.clone(),
                        images: side_pane_images,
                    });
                }

                let reminder = self.evaluate_goal_tool_result(call, Some(&output));
                let blocks = tool_output_to_content_blocks(call.id.clone(), output);
                self.add_message_with_duration(
                    Role::User,
                    blocks,
                    tool_elapsed.map(|elapsed| elapsed.as_millis() as u64),
                );
                self.append_goal_reminder(reminder);
            }
            Err(e) => {
                let _ = self.session_guard.record_tool_result(
                    &call.name,
                    &call.input,
                    &e.to_string(),
                    false,
                );
                self.budget_enforcer.record_result(&call.name, false);
                self.observe_goal_tool_result(call, None);
                // Wrap with a tool-specific recovery hint before the error
                // enters history, so the model's next attempt targets the fix
                // instead of repeating the call.
                let error_msg = cap_tool_content_for_history(
                    &call.name,
                    self.budget_enforcer
                        .recovery_error(&call.name, &call.input, &e),
                );
                let _ = event_tx.send(ServerEvent::ToolDone {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    output: error_msg.clone(),
                    error: Some(error_msg.clone()),
                    metadata: None,
                });
                self.add_message_with_duration(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: call.id.clone(),
                        content: error_msg,
                        is_error: Some(true),
                    }],
                    tool_elapsed.map(|elapsed| elapsed.as_millis() as u64),
                );
            }
        }

        logging::info(&format!(
            "Tool finished: {} at batch index {}",
            call.name, index
        ));
    }
}
