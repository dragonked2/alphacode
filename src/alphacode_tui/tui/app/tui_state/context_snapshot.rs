//! Context snapshot assembled from application state.
use super::*;

impl App {
    pub(super) fn context_snapshot_for_display(
        &self,
    ) -> crate::alphacode_tui::tui::ContextSnapshot {
        use crate::alphacode_tui::message::{ContentBlock, Role};
        use std::time::Instant;

        static CACHE: Mutex<Option<(Instant, CachedContextSnapshot)>> = Mutex::new(None);
        const TTL: Duration = Duration::from_millis(250);

        let session_key = if self.is_remote {
            self.remote_session_id
                .as_deref()
                .unwrap_or(&self.session.id)
        } else {
            self.session.id.as_str()
        };
        let message_count = if self.is_remote {
            self.display_messages.len()
        } else {
            self.session.messages.len()
        };
        let (compaction_count, compaction_summary_chars, is_compacting, compaction_fresh) =
            if self.is_remote {
                (0, 0, false, true)
            } else if self.provider.uses_alphacode_compaction() {
                match self.registry.compaction().try_read() {
                    Ok(manager) => (
                        manager.compacted_count(),
                        manager.summary_chars(),
                        manager.is_compacting(),
                        true,
                    ),
                    Err(_) => (0, 0, false, false),
                }
            } else {
                (0, 0, false, true)
            };

        if !compaction_fresh {
            return crate::alphacode_tui::tui::ContextSnapshot {
                info: None,
                revision: self.context_revision,
                fresh: false,
            };
        }

        if let Ok(cache) = CACHE.lock()
            && let Some((ts, cached)) = &*cache
            && ts.elapsed() < TTL
            && cached.session_key == session_key
            && cached.is_remote == self.is_remote
            && cached.display_messages_version == self.display_messages_version
            && cached.context_revision == self.context_revision
            && cached.message_count == message_count
            && cached.compaction_count == compaction_count
            && cached.compaction_summary_chars == compaction_summary_chars
            && cached.is_compacting == is_compacting
        {
            return cached.snapshot.clone();
        }

        let mut info = self.context_info.clone();
        info.session_context_chars = 0;

        // Compute dynamic stats from conversation
        let mut user_chars = 0usize;
        let mut user_count = 0usize;
        let mut asst_chars = 0usize;
        let mut asst_count = 0usize;
        let mut tool_call_chars = 0usize;
        let mut tool_call_count = 0usize;
        let mut tool_result_chars = 0usize;
        let mut tool_result_count = 0usize;

        if self.is_remote {
            for msg in &self.display_messages {
                match msg.role.as_str() {
                    "user" => {
                        user_count += 1;
                        user_chars += msg.content.len();
                    }
                    "assistant" => {
                        asst_count += 1;
                        asst_chars += msg.content.len();
                    }
                    "tool" => {
                        tool_result_count += 1;
                        tool_result_chars += msg.content.len();
                        if let Some(tool) = &msg.tool_data {
                            tool_call_count += 1;
                            tool_call_chars += tool.name.len()
                                + crate::alphacode_compaction_core::tool_input_bytes(&tool.input);
                        }
                    }
                    _ => {}
                }
            }
        } else {
            // Use the same compaction boundary as the cache key. A second
            // try_read can see a new summary or fail during a concurrent write.
            if compaction_count > 0 && compaction_summary_chars > 0 {
                user_count += 1;
                user_chars += compaction_summary_chars;
            }
            for msg in self.session.messages.iter().skip(compaction_count) {
                let mut has_session_context = false;
                let mut has_user_text = false;
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            if msg.role == Role::User
                                && text.starts_with("<system-reminder>\n# Session Context")
                            {
                                info.session_context_chars += text.len();
                                has_session_context = true;
                            } else {
                                match msg.role {
                                    Role::User => {
                                        has_user_text |= !text.is_empty();
                                        user_chars += text.len();
                                    }
                                    Role::Assistant => asst_chars += text.len(),
                                    Role::Unknown => {}
                                }
                            }
                        }
                        ContentBlock::ToolUse { name, input, .. } => {
                            tool_call_count += 1;
                            tool_call_chars += name.len()
                                + crate::alphacode_compaction_core::tool_input_bytes(input);
                        }
                        ContentBlock::ToolResult { content, .. } => {
                            tool_result_count += 1;
                            tool_result_chars += content.len();
                        }
                        ContentBlock::Reasoning { text } => {
                            asst_chars += text.len();
                        }
                        // History-only reasoning is never sent to a
                        // provider; charging for it overstates the
                        // context figure (mirrors `content_char_count`).
                        ContentBlock::ReasoningTrace { .. } => {}
                        ContentBlock::AnthropicThinking {
                            thinking,
                            signature,
                        } => {
                            asst_chars += thinking.len() + signature.len();
                        }
                        ContentBlock::OpenAIReasoning {
                            id,
                            summary,
                            encrypted_content,
                            status,
                        } => {
                            asst_chars += id.len()
                                + summary.iter().map(String::len).sum::<usize>()
                                + encrypted_content.as_ref().map(String::len).unwrap_or(0)
                                + status.as_ref().map(String::len).unwrap_or(0);
                        }
                        ContentBlock::Image { data, .. } => {
                            has_user_text = true;
                            user_chars += data.len();
                        }
                        ContentBlock::OpenAICompaction { encrypted_content } => {
                            user_chars += encrypted_content.len();
                        }
                        ContentBlock::Unknown => {}
                    }
                }
                // Count a mixed reminder/prompt once. Multiple reminder
                // blocks must never subtract earlier user messages.
                match msg.role {
                    Role::User if !has_session_context || has_user_text => user_count += 1,
                    Role::User => {}
                    Role::Assistant => asst_count += 1,
                    Role::Unknown => {}
                }
            }
        }

        // Use the last exact tool-definition measurement if available.
        // Fall back to the older rough estimate only before the first tool fetch.
        let tool_defs_count = if info.tool_defs_count > 0 {
            info.tool_defs_count
        } else {
            25
        };
        let tool_defs_chars = if info.tool_defs_chars > 0 {
            info.tool_defs_chars
        } else {
            tool_defs_count * 500
        };

        info.user_messages_chars = user_chars;
        info.user_messages_count = user_count;
        info.assistant_messages_chars = asst_chars;
        info.assistant_messages_count = asst_count;
        info.tool_calls_chars = tool_call_chars;
        info.tool_calls_count = tool_call_count;
        info.tool_results_chars = tool_result_chars;
        info.tool_results_count = tool_result_count;
        info.tool_defs_chars = tool_defs_chars;
        info.tool_defs_count = tool_defs_count;

        // Update total
        info.total_chars = info.system_prompt_chars
            + info.session_context_chars
            + info.project_agents_md_chars
            + info.global_agents_md_chars
            + info.skills_chars
            + info.selfdev_chars
            + info.memory_chars
            + info.prompt_overlay_chars
            + info.preferred_tools_chars
            + info.tool_defs_chars
            + info.user_messages_chars
            + info.assistant_messages_chars
            + info.tool_calls_chars
            + info.tool_results_chars;

        if let Ok(mut cache) = CACHE.lock() {
            *cache = Some((
                Instant::now(),
                CachedContextSnapshot {
                    session_key: session_key.to_owned(),
                    is_remote: self.is_remote,
                    display_messages_version: self.display_messages_version,
                    context_revision: self.context_revision,
                    message_count,
                    compaction_count,
                    compaction_summary_chars,
                    is_compacting,
                    snapshot: crate::alphacode_tui::tui::ContextSnapshot {
                        info: Some(info.clone()),
                        revision: self.context_revision,
                        fresh: true,
                    },
                },
            ));
        }

        crate::alphacode_tui::tui::ContextSnapshot {
            info: Some(info),
            revision: self.context_revision,
            fresh: true,
        }
    }
}
