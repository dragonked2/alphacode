//! Persist usable output before retrying an interrupted local provider stream.
use super::*;

impl App {
    pub(super) fn finish_failed_tool_batch(
        &mut self,
        calls: &[ToolCall],
        completed: &std::collections::HashMap<String, (String, bool)>,
    ) -> Result<()> {
        let result_ids: std::collections::HashSet<_> = self
            .session
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|block| match block {
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        let pending: Vec<_> = calls
            .iter()
            .filter(|call| !result_ids.contains(call.id.as_str()))
            .cloned()
            .collect();
        if let Some((current, remaining)) = pending.split_first() {
            self.record_interrupted_tool_outputs(current, remaining, completed)?;
        }
        Ok(())
    }

    pub(super) fn record_interrupted_tool_outputs(
        &mut self,
        current: &ToolCall,
        remaining: &[ToolCall],
        completed: &std::collections::HashMap<String, (String, bool)>,
    ) -> Result<()> {
        for (index, tool) in std::iter::once(current).chain(remaining).enumerate() {
            let (output, is_error) = completed.get(&tool.id).cloned().unwrap_or_else(|| (
                if index == 0 {
                    "Tool execution interrupted. Its outcome may be partial; inspect state before retrying."
                } else {
                    "Tool not run: the turn was interrupted before execution."
                }.to_string(), true,
            ));
            let content = vec![ContentBlock::ToolResult {
                tool_use_id: tool.id.clone(),
                content: output,
                is_error: Some(is_error),
            }];
            self.add_provider_message(Message {
                role: Role::User,
                content: content.clone(),
                timestamp: Some(chrono::Utc::now()),
                tool_duration_ms: None,
            });
            self.session.add_message(Role::User, content);
            self.tool_result_ids.insert(tool.id.clone());
        }
        self.session.save()?;
        Ok(())
    }

    pub(super) fn preserve_interrupted_response(
        &mut self,
        text: &str,
        reasoning: &str,
        provider_name: &str,
        store_reasoning: bool,
    ) -> Result<()> {
        self.commit_pending_streaming_assistant_message();
        let mut content = Vec::new();
        if !text.trim().is_empty() {
            content.push(ContentBlock::Text {
                text: text.to_owned(),
                cache_control: None,
            });
        }
        // A cut-off signature cannot be replayed. Retain only readable reasoning.
        crate::message::push_reasoning_blocks(
            &mut content,
            provider_name,
            reasoning,
            None,
            store_reasoning,
        );
        if !content.is_empty() {
            self.add_provider_message(Message {
                role: Role::Assistant,
                content: content.clone(),
                timestamp: Some(chrono::Utc::now()),
                tool_duration_ms: None,
            });
            self.session.add_message(Role::Assistant, content);
        }
        // Local calls are executed only after a completed message. Neither a
        // complete-but-unexecuted call nor partial JSON belongs in the transcript.
        let pending = &self.streaming_tool_calls;
        self.display_messages.retain(|message| {
            !message
                .tool_data
                .as_ref()
                .is_some_and(|tool| pending.iter().any(|candidate| candidate.id == tool.id))
        });
        self.bump_display_messages_version();
        self.streaming_tool_calls.clear();
        self.clear_streaming_render_state();
        self.stream_buffer.clear();
        self.session.save()?;
        Ok(())
    }

    /// Append the "previous response was interrupted" continuation reminder
    /// when the transcript ends with a (partial) assistant message, and
    /// persist the session. Returns true when a reminder was appended.
    /// Shared by the automatic partial resume below and the one-key manual
    /// resume (P-2), so both paths mark the continuation identically.
    pub(super) fn append_interrupted_continuation_reminder(&mut self) -> Result<bool> {
        self.append_provider_recovery_reminder(None)
    }

    fn append_provider_recovery_reminder(&mut self, tool_reminder: Option<&str>) -> Result<bool> {
        if tool_reminder.is_some_and(|reminder| {
            self.session.messages.last().is_some_and(|message| {
                message.role == Role::User
                    && matches!(message.content.as_slice(),
                    [ContentBlock::Text { text, .. }] if text == reminder)
            })
        }) {
            return Ok(false);
        }
        if tool_reminder.is_none()
            && !self
                .session
                .messages
                .last()
                .is_some_and(|m| m.role == Role::Assistant)
        {
            return Ok(false);
        }
        {
            let content = vec![ContentBlock::Text {
                text: tool_reminder.unwrap_or("<system-reminder>The previous response was interrupted. Continue from the partial response without repeating completed work.</system-reminder>").to_string(),
                cache_control: None,
            }];
            self.add_provider_message(Message {
                role: Role::User,
                content: content.clone(),
                timestamp: Some(chrono::Utc::now()),
                tool_duration_ms: None,
            });
            self.session.add_message_with_display_role(
                Role::User,
                content,
                Some(crate::session::StoredDisplayRole::System),
            );
            self.session.save()?;
        }
        Ok(true)
    }

    /// Status line shown while an in-turn busy retry waits (R-1): the
    /// attempt, the expected wait, and how long the turn has been running,
    /// so a long wait never reads as a hang. The terminal error for the
    /// turn is reported exactly once, after the budget is exhausted, by
    /// the error funnel — never from a retry path.
    pub(super) fn provider_busy_retry_status(
        &self,
        attempt: u32,
        budget: u32,
        wait_secs: u64,
    ) -> String {
        let elapsed = self
            .processing_started
            .map(|started| started.elapsed().as_secs())
            .unwrap_or(0);
        format!(
            "provider busy - retry {attempt}/{budget} in {wait_secs}s (turn elapsed {elapsed}s)"
        )
    }

    pub(super) fn prepare_partial_response_resume(
        &mut self,
        attempt: u32,
        delay: u64,
        error: &str,
    ) -> Result<()> {
        self.append_provider_recovery_reminder(
            crate::alphacode_provider_core::turn_stream::tool_argument_recovery_reminder(error),
        )?;
        crate::alphacode_app_core::agent::note_provider_error_auto_recovered();
        self.status = ProcessingStatus::WaitingForNetwork {
            listener: format!(
                "resuming partial response - attempt {attempt}, expected wait {delay}s; session saved; Esc to stop"
            ),
        };
        Ok(())
    }
}
