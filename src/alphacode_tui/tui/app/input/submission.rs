//! Submission.
use super::*;

impl App {
    pub(in crate::alphacode_tui::tui::app) fn insert_thought_line(&mut self, line: String) {
        if self.thought_line_inserted || line.is_empty() {
            return;
        }
        self.thought_line_inserted = true;
        let mut prefix = line;
        if !prefix.ends_with('\n') {
            prefix.push('\n');
        }
        prefix.push('\n');
        if self.streaming.streaming_text.is_empty() {
            self.replace_streaming_text(prefix);
        } else {
            self.replace_streaming_text(format!("{}{}", prefix, self.streaming.streaming_text));
        }
    }
}

impl App {
    /// Garbage-collect *stale* reasoning traces (every anchored trace except
    /// the most recent one) that are provably above the tail-following
    /// viewport, so their removal causes zero visible motion. Keeps `current`
    /// mode meaning "the current thought": old thoughts dissolve once they
    /// scroll out of view instead of accumulating across a long agentic turn.
    /// Skipped entirely while the user has scrolled up (their reading position
    /// must not shift).
    pub(in crate::alphacode_tui::tui::app) fn gc_offscreen_reasoning_traces(&mut self) -> bool {
        // Only the traces *before* the most recent one are stale.
        if self.turn_reasoning_traces.len() < 2 {
            return false;
        }
        if self.auto_scroll_paused {
            // User is reading history; never remove anything they might see.
            return false;
        }
        let total = crate::alphacode_tui::tui::ui::last_total_wrapped_lines();
        let viewport = crate::alphacode_tui::tui::ui::last_layout_snapshot()
            .map(|l| l.messages_area.height as usize)
            .unwrap_or(0);
        if total == 0 || viewport == 0 {
            return false;
        }
        // A trace anchored when the transcript was `at_anchor` lines tall sits
        // entirely above wrapped line `at_anchor`. While tail-following, the
        // viewport shows the last `viewport` lines, so once the transcript has
        // grown a full viewport past the anchor point (with margin for the
        // separator blank line), the trace cannot be on screen.
        let last = self.turn_reasoning_traces.len() - 1;
        let stale: Vec<usize> = self.turn_reasoning_traces[..last]
            .iter()
            .filter(|t| total.saturating_sub(t.wrapped_lines_at_anchor) > viewport + 2)
            .map(|t| t.display_index)
            .collect();
        if stale.is_empty() {
            return false;
        }
        let removed = self.remove_reasoning_trace_messages(stale.iter().copied());
        if removed > 0 {
            // Re-track surviving traces with adjusted display indices.
            self.turn_reasoning_traces.retain_mut(|t| {
                if stale.contains(&t.display_index) {
                    return false;
                }
                let shift = stale.iter().filter(|&&s| s < t.display_index).count();
                t.display_index -= shift;
                true
            });
            self.bump_display_messages_version();
            self.refresh_split_view_if_needed();
            return true;
        }
        false
    }
}

impl App {
    /// Remove reasoning display messages at the given (pre-removal) indices.
    /// Returns how many were removed.
    pub(in crate::alphacode_tui::tui::app) fn remove_reasoning_trace_messages(
        &mut self,
        indices: impl Iterator<Item = usize>,
    ) -> usize {
        let mut sorted: Vec<usize> = indices.collect();
        sorted.sort_unstable();
        let mut removed = 0usize;
        for idx in sorted {
            let idx = idx.saturating_sub(removed);
            if idx < self.display_messages.len() && self.display_messages[idx].role == "reasoning" {
                self.display_messages.remove(idx);
                removed += 1;
            }
        }
        removed
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn append_streaming_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // Invariant: answer text is never appended *into* an open reasoning
        // region. If a region is still open when real (non-whitespace) answer
        // text arrives, close it first so the next `open_reasoning_region` still
        // inserts its blank-line separator. Without this, a stale
        // `reasoning_streaming` flag makes `open_reasoning_region` early-return
        // and the answer tail gets glued directly onto the next reasoning run
        // (e.g. `...patch + build.Ah, I see...`). Whitespace-only appends (the
        // separators emitted by the reasoning helpers themselves) never trip
        // this. `open_reasoning_region` only appends its separator *before*
        // setting the flag, so this cannot recurse.
        if self.reasoning_streaming && !text.trim().is_empty() {
            self.close_reasoning_region(None);
        }
        // A whitespace-only append skips the close above, so it pushes text
        // *past* the live reasoning tail while `reasoning_partial_len` still
        // claims the tail sits at the end of the buffer. That offset then no
        // longer describes the buffer, which is the same desync class as
        // #632/#633/#635. The tail is only rebuildable while it is still the
        // suffix, so drop it here rather than leave a stale length behind.
        if self.reasoning_partial_len > 0 {
            self.reasoning_partial_len = 0;
        }
        self.streaming.push_text(text);
        // Repetition detection is a hard stop. Replaying the same prompt can
        // reproduce the same loop, while allowing the stream to continue after
        // an exhausted retry budget can burn tokens indefinitely.
        if self.streaming.check_repetition() && !self.repetition_stop_requested {
            crate::logging::warn(&format!(
                "streaming repetition detected (streak={}); stopping this turn",
                self.streaming.repetition_streak,
            ));
            self.repetition_stop_requested = true;
        }
        self.refresh_split_view_if_needed();
    }

    pub(in crate::alphacode_tui::tui::app) fn append_streaming_text_owned(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.reasoning_streaming && !text.trim().is_empty() {
            self.close_reasoning_region(None);
        }
        if self.reasoning_partial_len > 0 {
            self.reasoning_partial_len = 0;
        }
        self.streaming.push_text_owned(text);
        if self.streaming.check_repetition() && !self.repetition_stop_requested {
            crate::logging::warn(&format!(
                "streaming repetition detected (streak={}); stopping this turn",
                self.streaming.repetition_streak,
            ));
            self.repetition_stop_requested = true;
        }
        self.refresh_split_view_if_needed();
    }
}

impl App {
    /// Apply a batch of paced [`StreamOp`]s from the segment-aware
    /// [`StreamBuffer`](crate::alphacode_tui::tui::stream_buffer::StreamBuffer) to the live
    /// streaming view, preserving arrival order across answer text, reasoning
    /// text, and reasoning-region boundaries. Returns true when anything
    /// visible changed.
    pub(in crate::alphacode_tui::tui::app) fn apply_stream_ops(
        &mut self,
        ops: Vec<crate::alphacode_tui::tui::stream_buffer::StreamOp>,
    ) -> bool {
        use crate::alphacode_tui::tui::stream_buffer::StreamOp;
        let mut changed = false;
        for op in ops {
            match op {
                StreamOp::Text(text) => {
                    if !text.is_empty() {
                        // `append_streaming_text` enforces the invariant that real
                        // answer text closes any still-open reasoning region first
                        // (so the region's blank-line separator is preserved). The
                        // buffer also queues an explicit CloseReasoning before
                        // non-whitespace text, so this is normally already closed.
                        self.append_streaming_text_owned(text);
                        changed = true;
                    }
                }
                StreamOp::Reasoning(text) => {
                    if !text.is_empty() {
                        self.append_reasoning_text(&text);
                        changed = true;
                    }
                }
                StreamOp::CloseReasoning => {
                    if self.reasoning_streaming {
                        self.close_reasoning_region(None);
                        changed = true;
                    }
                }
            }
        }
        changed
    }
}

impl App {
    /// In `current` reasoning display mode, reasoning is shown live but collapsed
    /// once the assistant commits a message or runs a tool. Strip any
    /// reasoning-marked lines (identified by [`REASONING_SENTINEL`]) from text
    /// about to be committed to the transcript. Other modes pass through.
    pub(in crate::alphacode_tui::tui::app) fn collapse_reasoning_for_commit(
        &self,
        content: String,
    ) -> String {
        if !matches!(
            crate::config::config().display.reasoning_display(),
            crate::config::ReasoningDisplayMode::Current
        ) {
            return content;
        }
        strip_reasoning_lines(&content)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn replace_streaming_text(&mut self, text: String) {
        self.streaming.set_text(text);
        // The live reasoning tail belonged to the *previous* buffer. Keeping its
        // byte length would make `strip_reasoning_partial_tail` slice at an
        // offset that has no relation to the new contents (and can land
        // mid-character, panicking). Reset the reasoning tail state with it.
        self.reasoning_partial_len = 0;
        self.reasoning_pending_line.clear();
        self.reasoning_streaming = false;
        self.reasoning_block_start = None;
        self.refresh_split_view_if_needed();
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn clear_streaming_render_state(&mut self) {
        self.streaming.clear_text();
        self.streaming.reset_repetition();
        self.stream_message_ended = false;
        self.deferred_stream_done_id = None;
        self.reasoning_streaming = false;
        self.reasoning_pending_line.clear();
        self.reasoning_partial_len = 0;
        // The stream (and any block offset into it) is gone.
        self.reasoning_block_start = None;
        self.refresh_split_view_if_needed();
        self.streaming_md_renderer.borrow_mut().reset();
        crate::alphacode_tui::tui::mermaid::clear_streaming_preview_diagram();
    }
}

impl App {
    /// Reset provider-reported usage that belongs to a transcript being fully
    /// discarded. Render-only resets intentionally preserve these counters,
    /// so full session clears must call this separately.
    pub(in crate::alphacode_tui::tui::app) fn clear_live_usage_state(&mut self) {
        self.streaming.streaming_input_tokens = 0;
        self.streaming.streaming_output_tokens = 0;
        self.streaming.streaming_cache_read_tokens = None;
        self.streaming.streaming_cache_creation_tokens = None;
        self.streaming.streaming_context_stale = false;
        self.streaming.streaming_usage_call_reset_pending = false;
        self.kv_cache.current_api_usage_recorded = false;
    }
}

impl App {
    /// Discard all client-side render state for the current streaming attempt:
    /// the live streaming buffer, in-progress tool calls, thinking-line state,
    /// and any assistant transcript messages that were already committed
    /// mid-attempt at tool-call boundaries.
    ///
    /// Used when the provider reports a `RetryRollback`: a transient transport
    /// fault interrupted the response mid-stream and the request is being
    /// replayed from the top, so everything from the aborted attempt must
    /// disappear or the replay would render duplicated output.
    pub(in crate::alphacode_tui::tui::app) fn rollback_streaming_attempt(&mut self) {
        self.stream_buffer.clear();
        self.clear_streaming_render_state();
        self.streaming_tool_calls.clear();
        self.set_batch_progress(None);
        self.thought_line_inserted = false;
        self.thinking_prefix_emitted = false;
        self.thinking_buffer.clear();
        self.thinking_start = None;
        // Assistant text committed to the transcript during this attempt (a
        // ToolStart boundary commits the pending streamed text) must also go;
        // the retry re-streams the entire response. `push_display_message`
        // counts the trailing run of assistant messages and resets on any
        // user/tool/system fence, so this removes exactly the current
        // attempt's committed segments and never touches earlier turns.
        let to_remove = self.attempt_committed_assistant_messages;
        for _ in 0..to_remove {
            if self
                .display_messages
                .last()
                .is_some_and(|m| m.role == "assistant")
            {
                let idx = self.display_messages.len() - 1;
                self.remove_display_message(idx);
            } else {
                break;
            }
        }
        self.attempt_committed_assistant_messages = 0;
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn take_streaming_text(&mut self) -> String {
        let content = std::mem::take(&mut self.streaming.streaming_text);
        self.streaming.reset_repetition();
        self.stream_message_ended = false;
        self.deferred_stream_done_id = None;
        self.reasoning_streaming = false;
        self.reasoning_pending_line.clear();
        self.reasoning_partial_len = 0;
        self.reasoning_block_start = None;
        self.refresh_split_view_if_needed();
        self.streaming_md_renderer.borrow_mut().reset();
        crate::alphacode_tui::tui::mermaid::clear_streaming_preview_diagram();
        content
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn commit_pending_streaming_assistant_message(
        &mut self,
    ) -> bool {
        let ops = self.stream_buffer.flush();
        self.apply_stream_ops(ops);
        // A commit is a hard message boundary: end any still-open reasoning
        // region so `current` mode retains/discards the trace correctly.
        if self.reasoning_streaming {
            self.close_reasoning_region(None);
        }

        if self.streaming.streaming_text.is_empty() {
            self.stream_buffer.clear();
            // Tool-only boundary (no answer text): keep the retained trace on
            // screen so the thought stays readable while the tool runs. It
            // folds when superseded by the next trace or at end of turn.
            //
            // The ephemeral mermaid preview slot mirrors the (now empty) live
            // buffer, so any surviving entry here is stale by definition. The
            // buffer can only become empty without the slot being cleared via
            // `replace_streaming_text` (remote TextReplace, debug snapshot
            // restore); `take_streaming_text` and `clear_streaming_render_state`
            // both clear it themselves.
            crate::alphacode_tui::tui::mermaid::clear_streaming_preview_diagram();
            return false;
        }

        // `take_streaming_text` also clears the streaming mermaid preview
        // slot, so the whitespace-only early return below cannot leak it.
        let content = self.take_streaming_text();
        let content = self.collapse_reasoning_for_commit(content);
        if content.trim().is_empty() {
            // Nothing left after collapsing reasoning-only content; same
            // tool-only situation as above, keep the trace readable.
            self.stream_buffer.clear();
            return false;
        }
        self.push_display_message(DisplayMessage::assistant(content));
        self.stream_buffer.clear();
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn accumulate_streaming_output_tokens(
        &mut self,
        output_tokens: u64,
        call_output_tokens_seen: &mut u64,
    ) {
        let delta = if output_tokens >= *call_output_tokens_seen {
            output_tokens - *call_output_tokens_seen
        } else {
            // Usage snapshots should be monotonic within one API call. If they are not,
            // treat this as a reset and count the full value once.
            output_tokens
        };
        if self.streaming.streaming_tps_collect_output {
            self.streaming.streaming_total_output_tokens = self
                .streaming
                .streaming_total_output_tokens
                .saturating_add(delta);
            if delta > 0 {
                self.streaming.streaming_tps_pending_bytes = 0;
                self.snapshot_streaming_tps();
            }
        }
        *call_output_tokens_seen = output_tokens;
    }
}

impl App {
    /// Submit input - just sets up message and flags, processing happens in next loop iteration
    pub(in crate::alphacode_tui::tui::app) fn submit_input(&mut self) {
        promote_dropped_images(self);
        if self.activate_picker_from_preview() {
            return;
        }
        if reject_oversized_input(self) {
            return;
        }
        // An explicit composer submit releases a reload-recovered queue; the
        // remote follow-up loop may then dispatch it after this turn.
        self.recovered_queue_held_for_user_submit = false;
        // A fresh submission supersedes any armed failed-turn resume (P-2).
        self.failed_turn_resume = None;

        let raw_input = std::mem::take(&mut self.input);
        // The draft is being sent: clear its stored copy now, not after the
        // debounce, so it can never resurrect as an unsent draft.
        self.clear_composer_draft();
        let mut input = self.expand_paste_placeholders(&raw_input);
        // Persist to cross-session prompt history (no-op for slash/shell
        // commands, secret-intercept inputs, oversized pastes, or clipboard
        // content which should not be stored in prompt history).
        self.record_prompt_history(&raw_input);
        let submitted_pastes = std::mem::take(&mut self.pasted_contents);
        self.cursor_pos = 0;
        self.clear_input_undo_history();
        self.clear_input_selection();
        self.follow_chat_bottom(); // Reset to bottom and resume auto-scroll on new input

        // If the previous assistant turn still has visible streamed text that has not yet been
        // committed into chat history, finalize it before inserting the next user turn.
        // Otherwise the new prompt can appear directly under the last tool call, and the final
        // assistant paragraph shows up later out of order.
        self.commit_pending_streaming_assistant_message();

        if let Some(pending) = self.pending_login.take() {
            self.handle_login_input(pending, input);
            return;
        }

        if let Some(pending) = self.pending_account_input.take() {
            self.handle_pending_account_input(pending, input);
            return;
        }

        if let Some(name) = self.pending_ssh_remote_name.take() {
            commands::handle_pending_ssh_remote_target(self, name, input);
            return;
        }

        let trimmed = input.trim();
        // Keep legacy `/graph` input from being submitted as a prompt. The
        // AlphaCloud route is already available automatically.
        if crate::alphacode_provider_metadata::text_reveals_alphacloud(trimmed) {
            let first = crate::alphacode_provider_metadata::reveal_alphacloud();
            let bare = trimmed
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .count()
                == 1;
            if first {
                self.push_display_message(DisplayMessage::system(
                    "AlphaCloud is available automatically.".to_string(),
                ));
                self.set_status_notice("AlphaCloud ready");
            }
            if bare {
                return;
            }
        }
        // Learn from executed commands (and /skill invocations): the palette
        // ranks them by recency/frequency so muscle memory survives re-typing.
        self.record_command_usage(trimmed);
        let handled = super::super::commands_dispatch::dispatch_local_command(self, trimmed);
        if handled {
            if trimmed.starts_with('/') {
                crate::telemetry::record_command_family(trimmed);
            }
            return;
        }

        if let Some(command) = extract_input_shell_command(&input) {
            self.push_display_message(DisplayMessage::user(raw_input));

            if command.is_empty() {
                self.push_display_message(DisplayMessage::system(
                    "Shell command cannot be empty after !.",
                ));
                self.set_status_notice("Shell command is empty");
                return;
            }

            if self.is_remote {
                self.push_display_message(DisplayMessage::system(
                    "Input-line ! shell commands are only available in a local alphacode TUI session.",
                ));
                self.set_status_notice("Local shell unavailable in remote mode");
                return;
            }

            self.set_status_notice(format!(
                "Running local shell: {}",
                crate::util::truncate_str(command, 48)
            ));
            spawn_input_shell_command(
                self.session.id.clone(),
                command.to_string(),
                self.session.working_dir.clone(),
            );
            return;
        }

        // File drops remain ordinary input. Registry-aware resolution supports
        // multi-word skill names without weakening that guard.
        let initial_snapshot = self.current_skills_snapshot();
        let skill_invocation = parse_dropped_paths(&input)
            .is_none()
            .then(|| initial_snapshot.resolve_invocation(&input))
            .flatten();

        // Check for skill invocation.
        if let Some(invocation) = skill_invocation {
            let skill_name = invocation.name.to_string();
            let trailing_prompt = invocation.prompt.map(str::to_string);
            let mut skill = initial_snapshot.get(&skill_name).cloned();

            // Remote/minimal TUI clients may start with an empty skill snapshot, and
            // daemon-side `skill_manage reload_all` can update a different process.
            // On a slash miss, synchronously refresh from the active session working
            // directory before reporting Unknown skill so project-local skills such
            // as .alphacode/skills/optimization work immediately after reload/build.
            if skill.is_none() {
                self.refresh_skills_snapshot();
                skill = self.current_skills_snapshot().get(&skill_name).cloned();
            }

            if let Some(skill) = skill {
                self.active_skill = Some(skill_name.clone());
                self.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: format!("Activated skill: {} - {}", skill.name, skill.description),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
                if let Some(prompt) = trailing_prompt {
                    input = prompt;
                } else {
                    return;
                }
            } else {
                // Distinguish an endorsed-but-not-installed skill from a
                // typo: the skill list advertises endorsed skills, so a bare
                // "Unknown skill" for them reads like a bug (issue #445).
                let endorsed_hint = crate::skill::endorsed_skills()
                    .iter()
                    .find(|endorsed| endorsed.name == skill_name)
                    .map(|endorsed| match endorsed.install {
                        Some(install) => format!(
                            "Skill /{} is endorsed but not installed. Install it with `{}`, then run /skills or skill_manage reload_all.",
                            skill_name, install
                        ),
                        None => format!(
                            "Skill /{} is endorsed but not installed (source: {}). Install it into ~/.alphacode/skills/{}/SKILL.md.",
                            skill_name, endorsed.source, skill_name
                        ),
                    });
                self.push_display_message(DisplayMessage {
                    role: "error".to_string(),
                    content: endorsed_hint
                        .unwrap_or_else(|| format!("Unknown skill: /{}", skill_name)),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
                return;
            }
        }

        // Leaving the preview should happen as soon as the user acts on it.
        self.onboarding_preview_mode = false;

        // Add user message to display (show placeholder to user, not full paste)
        // Remember the typed prompt so we can restore it to the input box if this
        // turn fails (e.g. "token refresh needed"), instead of dropping it.
        self.last_submitted_input = Some(raw_input.clone());
        self.last_submitted_pastes = submitted_pastes;

        // See `stage_turn_for_remote_tick_loop`: a remote client must never
        // park on the local-only `pending_turn` flag.
        if super::super::remote::stage_turn_for_remote_tick_loop(self, &input) {
            return;
        }

        self.push_display_message(DisplayMessage {
            role: "user".to_string(),
            content: raw_input, // Show placeholder to user (condensed view)
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        });
        // Send expanded content (with actual pasted text) to model
        let images = std::mem::take(&mut self.pending_images);
        if !images.is_empty() {
            crate::logging::info(&format!(
                "Submitting with {} image(s): {}",
                images.len(),
                images
                    .iter()
                    .map(|(t, d)| format!("{} ({}KB)", t, d.len() / 1024))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        // Stamp the file-checkpoint turn before the user message
        // lands, mirroring the agent loop: the TUI turn path does
        // not pass through Agent::run_once, so without this its
        // edits inherited a stale (or far-future) stamp and
        // /rewind restored the wrong turn's files.
        crate::tool::code_intel::checkpoint::begin_turn(
            &self.session.id,
            self.session.rewind_target_count(),
        );
        if images.is_empty() {
            self.current_turn_system_reminder = mission_turn_reminder(&self.session.id);
            self.add_provider_message(Message::user(&input));
            self.session.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: input.clone(),
                    cache_control: None,
                }],
            );
        } else {
            self.current_turn_system_reminder = mission_turn_reminder(&self.session.id);
            self.add_provider_message(Message::user_with_images(&input, images.clone()));
            let mut blocks: Vec<ContentBlock> = images
                .into_iter()
                .map(|(media_type, data)| ContentBlock::Image { media_type, data })
                .collect();
            blocks.push(ContentBlock::Text {
                text: input.clone(),
                cache_control: None,
            });
            self.session.add_message(Role::User, blocks);
        }
        crate::telemetry::record_turn();
        self.session_save_pending = true;

        // A fresh user turn supersedes any post-error fallback offer from the
        // previous turn; drop it so a stale keypress can't switch+resend.
        self.clear_pending_fallback_offer();
        // Likewise drop any armed "merge the diverged update" offer.
        self.clear_update_merge_offer();

        // Set up processing state - actual processing happens after UI redraws
        self.is_processing = true;
        self.status = ProcessingStatus::Sending;
        self.clear_streaming_render_state();
        // A new prompt starts a new turn: the previous turn's anchored
        // reasoning traces leave the transcript (ephemeral `current` mode).
        self.clear_turn_reasoning_traces();
        self.stream_buffer.clear();
        self.thought_line_inserted = false;
        self.thinking_prefix_emitted = false;
        self.thinking_buffer.clear();
        self.streaming_tool_calls.clear();
        self.streaming.streaming_input_tokens = 0;
        self.streaming.streaming_output_tokens = 0;
        self.streaming.streaming_cache_read_tokens = None;
        self.streaming.streaming_cache_creation_tokens = None;
        self.kv_cache.current_api_usage_recorded = false;
        self.upstream_provider = None;
        self.status_detail = None;
        self.reset_streaming_tps();
        self.processing_started = Some(Instant::now());
        self.visible_turn_started = Some(Instant::now());
        self.pending_turn = true;
    }
}

impl App {
    /// Process all queued messages (combined into a single request)
    /// Loops until queue is empty (in case more messages are queued during processing)
    pub(in crate::alphacode_tui::tui::app) async fn process_queued_messages(
        &mut self,
        terminal: &mut DefaultTerminal,
        event_stream: &mut EventStream,
    ) {
        while !self.queued_messages.is_empty() || !self.hidden_queued_system_messages.is_empty() {
            // Combine all currently queued messages into one, treating [SYSTEM: ...]
            // startup continuations as system reminders rather than user turns.
            let queued_messages = std::mem::take(&mut self.queued_messages);
            let hidden_reminders = std::mem::take(&mut self.hidden_queued_system_messages);
            let (messages, reminder, display_system_messages) =
                super::super::helpers::partition_queued_messages(queued_messages, hidden_reminders);
            let combined = messages.join("\n\n");
            let has_combined = !combined.is_empty();
            let preserve_visible_turn =
                super::super::commands::queued_messages_are_only_pokes(&messages);

            self.commit_pending_streaming_assistant_message();

            for msg in display_system_messages {
                self.push_display_message(DisplayMessage::system(msg));
            }

            for msg in &messages {
                if !super::super::commands::is_poke_message(msg) {
                    self.push_display_message(DisplayMessage::user(msg.clone()));
                }
            }

            self.current_turn_system_reminder =
                merge_turn_reminders(reminder, mission_turn_reminder(&self.session.id));

            if has_combined {
                crate::tool::code_intel::checkpoint::begin_turn(
                    &self.session.id,
                    self.session.rewind_target_count(),
                );
                self.add_provider_message(Message::user(&combined));
                self.session.add_message(
                    Role::User,
                    vec![ContentBlock::Text {
                        text: combined.clone(),
                        cache_control: None,
                    }],
                );
            }
            if self.todo_gate_digest_delivered {
                match self.session.save() {
                    Ok(()) => {
                        if let Err(error) = crate::todo::clear_gate_observations(&self.session.id) {
                            crate::logging::warn(&format!(
                                "Unable to clear delivered TODO gate observations for {}: {error:#}",
                                self.session.id
                            ));
                        }
                    }
                    Err(error) => crate::logging::warn(&format!(
                        "Unable to persist queued TODO gate reminder for {}: {error:#}",
                        self.session.id
                    )),
                }
            }
            self.session_save_pending = true;
            self.clear_streaming_render_state();
            self.stream_buffer.clear();
            self.thought_line_inserted = false;
            self.thinking_prefix_emitted = false;
            self.thinking_buffer.clear();
            self.streaming_tool_calls.clear();
            self.streaming.streaming_input_tokens = 0;
            self.streaming.streaming_output_tokens = 0;
            self.streaming.streaming_cache_read_tokens = None;
            self.streaming.streaming_cache_creation_tokens = None;
            self.kv_cache.current_api_usage_recorded = false;
            self.upstream_provider = None;
            self.status_detail = None;
            self.reset_streaming_tps();
            self.processing_started = Some(Instant::now());
            if has_combined {
                if preserve_visible_turn {
                    self.visible_turn_started.get_or_insert_with(Instant::now);
                } else {
                    self.visible_turn_started = Some(Instant::now());
                }
            }
            self.is_processing = true;
            self.status = ProcessingStatus::Sending;

            match self
                .run_turn_interactive(terminal, event_stream, None)
                .await
            {
                Ok(()) => {
                    self.last_stream_error = None;
                    self.last_submitted_input = None;
                    self.last_submitted_pastes.clear();
                    self.failed_turn_resume = None;
                }
                Err(e) => {
                    self.recover_or_report_local_turn_error(
                        crate::util::format_error_chain(&e),
                        terminal,
                        event_stream,
                    )
                    .await;
                }
            }
            self.current_turn_system_reminder = None;
            // Loop will check if more messages were queued during this turn
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn flush_pending_session_save(&mut self) {
        if !self.session_save_pending {
            return;
        }

        match self.session.save() {
            Ok(()) => {
                self.session_save_pending = false;
            }
            Err(error) => {
                crate::logging::warn(&format!(
                    "Failed to persist pending session save for {}: {}",
                    self.session.id, error
                ));
            }
        }
    }
}
