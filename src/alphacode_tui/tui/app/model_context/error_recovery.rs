//! Error recovery.
use super::*;

impl App {
    /// Put the prompt that started the failed turn back into the input box so the
    /// user does not lose what they typed when a turn errors out (for example a
    /// "token refresh needed" / auth error). Only restores when the input box is
    /// empty, so we never clobber text the user has already started typing.
    pub(in crate::alphacode_tui::tui::app) fn restore_failed_input_to_box(&mut self) {
        let pastes = std::mem::take(&mut self.last_submitted_pastes);
        let Some(prompt) = self.last_submitted_input.take() else {
            return;
        };
        if prompt.trim().is_empty() {
            return;
        }
        if !self.input.is_empty() {
            // User already started a new prompt; do not overwrite it.
            return;
        }
        self.input = prompt;
        self.pasted_contents = pastes;
        self.cursor_pos = self.input.len();
        self.clear_input_undo_history();
        self.clear_input_selection();
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        self.set_status_notice("Prompt restored to input after error");
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_turn_error(
        &mut self,
        error: impl Into<String>,
    ) {
        let error = error.into();
        self.last_stream_error = Some(error.clone());
        self.restore_failed_input_to_box();

        if let Some(prompt) = crate::provider::parse_failover_prompt_message(&error) {
            self.handle_provider_failover_prompt(prompt);
            return;
        }

        let summary = concise_error_summary(&error);
        show_expandable_error_details(&summary, &error);

        if is_request_payload_too_large_error(&error) {
            // 413 is a request body-size rejection driven by inline images.
            // Strip oversized images so a manual resubmit has a smaller body.
            let stripped = self
                .session
                .strip_oversized_images(crate::compaction::PAYLOAD_IMAGE_CHAR_BUDGET);
            if stripped > 0 {
                self.messages.clear();
                self.reseed_compaction_from_provider_messages();
                let image_label = if stripped == 1 { "image" } else { "images" };
                self.push_display_message(DisplayMessage::error(format!(
                    "Request was too large. Removed {stripped} inline {image_label}; you can retry."
                )));
            } else {
                self.push_display_message(DisplayMessage::error(
                    "Request body was too large. No oversized inline images could be removed. Run /fix to try recovery."
                        .to_string(),
                ));
                super::super::commands::stop_auto_poke_for_non_retryable_error(self, &error);
                self.stop_overnight_auto_poke_for_non_retryable_error(&error);
            }
            return;
        }

        if is_context_limit_error(&error) {
            self.push_display_message(DisplayMessage::error(
                "Context limit reached. Use /compact to reduce context or /fix to recover into a new session.",
            ));
            super::super::commands::stop_auto_poke_for_non_retryable_error(self, &error);
            self.stop_overnight_auto_poke_for_non_retryable_error(&error);
        } else {
            // Offer a one-keypress switch to the next best model/auth-method
            // (e.g. broken API key -> working OAuth login) before giving up. The
            // offer is informational; auto-poke still stops so an unattended loop
            // does not silently keep retrying a path that needs a human decision.
            let offered = self.offer_fallback_after_error(&error);
            if offered {
                self.push_display_message(DisplayMessage::error(format!(
                    "Request failed: {}",
                    summary
                )));
            } else {
                self.push_display_message(DisplayMessage::error(format!(
                    "{}\n{}",
                    failure_guidance(&error),
                    summary,
                )));
            }
            super::super::commands::stop_auto_poke_for_non_retryable_error(self, &error);
            self.stop_overnight_auto_poke_for_non_retryable_error(&error);
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) async fn recover_or_report_local_turn_error(
        &mut self,
        error: String,
        terminal: &mut DefaultTerminal,
        event_stream: &mut EventStream,
    ) {
        self.last_stream_error = None;
        let recovered = if is_request_payload_too_large_error(&error) {
            self.try_recover_payload_too_large_and_retry(terminal, event_stream)
                .await
        } else if is_context_limit_error(&error) {
            self.try_auto_compact_and_retry(terminal, event_stream)
                .await
        } else {
            false
        };
        if !recovered {
            // A failed recovery send has already reported its newer error.
            if self.last_stream_error.is_none() {
                self.handle_turn_error(error);
            }
            super::super::commands::clear_queued_poke_messages(self);
        }
    }
}

impl App {
    /// Attempt recovery after a provider HTTP 413 "request too large" error by
    /// stripping oversized inline images (oldest-first) from the persisted
    /// transcript, then retrying the turn. Returns true if the retry succeeded.
    ///
    /// This is the byte-size counterpart to `try_auto_compact_and_retry`: 413 is
    /// driven by base64 image payload size, which token-budget compaction
    /// deliberately undercounts, so ordinary compaction would not shrink the
    /// request and the retry would 413 again.
    pub(in crate::alphacode_tui::tui::app) async fn try_recover_payload_too_large_and_retry(
        &mut self,
        terminal: &mut DefaultTerminal,
        event_stream: &mut EventStream,
    ) -> bool {
        if self.is_remote {
            return false;
        }

        let stripped = self
            .session
            .strip_oversized_images(crate::compaction::PAYLOAD_IMAGE_CHAR_BUDGET);
        if stripped == 0 {
            return false;
        }

        // Transcript changed: drop the local materialized scratch copy so the
        // next API call rebuilds from the reduced session, and reseed compaction
        // bookkeeping from the new provider view.
        self.messages.clear();
        self.reseed_compaction_from_provider_messages();

        self.push_display_message(DisplayMessage::system(format!(
            "⚡ Request was too large; dropped {} oversized image(s) and retrying...",
            stripped
        )));

        self.reset_state_for_compaction_retry();
        self.run_compaction_retry_turn(terminal, event_stream).await
    }
}

impl App {
    /// Reset session and streaming state so a turn can be safely retried after
    /// an emergency compaction or truncation changed the context.
    ///
    /// Every auto-recovery path used to inline this same ~15-line block; keeping
    /// it in one place means they can no longer drift apart (e.g. one path
    /// forgetting to clear `streaming_cache_creation_tokens`). Callers that hold
    /// the compaction manager lock must `drop` it before calling this.
    pub(super) fn reset_state_for_compaction_retry(&mut self) {
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        self.context_warning_shown = false;
        self.clear_streaming_render_state();
        self.stream_buffer.clear();
        self.streaming_tool_calls.clear();
        self.streaming.streaming_input_tokens = 0;
        self.streaming.streaming_output_tokens = 0;
        self.streaming.streaming_cache_read_tokens = None;
        self.streaming.streaming_cache_creation_tokens = None;
        self.kv_cache.current_api_usage_recorded = false;
        self.thought_line_inserted = false;
        self.thinking_prefix_emitted = false;
        self.thinking_buffer.clear();
        self.status = ProcessingStatus::Sending;
    }
}

impl App {
    /// Run a retry turn after compaction and report whether it succeeded,
    /// clearing the materialized message scratch buffer and recording/handling
    /// any turn error. Shared by every compaction auto-retry path.
    pub(super) async fn run_compaction_retry_turn(
        &mut self,
        terminal: &mut DefaultTerminal,
        event_stream: &mut EventStream,
    ) -> bool {
        let retry_result = self
            .run_turn_interactive(terminal, event_stream, None)
            .await;
        self.messages.clear();
        match retry_result {
            Ok(()) => {
                self.last_stream_error = None;
                true
            }
            Err(e) => {
                self.handle_turn_error(crate::util::format_error_chain(&e));
                false
            }
        }
    }
}

impl App {
    /// Attempt automatic compaction and retry when context limit is exceeded.
    /// Returns true if the retry succeeded.
    pub(in crate::alphacode_tui::tui::app) async fn try_auto_compact_and_retry(
        &mut self,
        terminal: &mut DefaultTerminal,
        event_stream: &mut EventStream,
    ) -> bool {
        if self.is_remote || !self.provider.supports_compaction() {
            return false;
        }

        self.push_display_message(DisplayMessage::system(
            "⚠️ Context limit exceeded - auto-compacting and retrying...".to_string(),
        ));

        // Force the compaction manager to think we're at the limit
        let compaction = self.registry.compaction();
        let compact_started = match compaction.try_write() {
            Ok(mut manager) => {
                let mut provider_messages = self.materialized_provider_messages();
                // Record what the context *actually* weighs before faking the
                // counter. We raise the observed count to the limit purely so
                // the compactor agrees it is out of room, but
                // `effective_token_count_with` returns `max(estimate,
                // observed)`, so leaving the faked value in place made the
                // emitted event report `pre_tokens` as the entire context
                // window. A 18k conversation was announced as
                // "256,000->18,319 tokens", which reads as though the system
                // prompt had exploded. It had not.
                let real_pre_tokens = manager.effective_token_count_with(&provider_messages) as u64;
                manager.update_observed_input_tokens(self.context_limit);
                let usage = manager.context_usage_with(&provider_messages);
                if usage > 1.5 {
                    let recovery = manager.recover_within_budget(&mut provider_messages);
                    if recovery.did_anything() {
                        self.messages = provider_messages;
                        self.sync_session_compaction_state_from_manager(&manager);
                        drop(manager);
                        self.reset_state_for_compaction_retry();

                        self.push_display_message(DisplayMessage::system(format!(
                            "{} Retrying...",
                            recovery.summary_line(usage)
                        )));
                        return self.run_compaction_retry_turn(terminal, event_stream).await;
                    }
                    false
                } else {
                    // Put the honest count back before compacting, so the
                    // `pre_tokens` on the event we are about to emit is the real
                    // pre-compaction size. The faked value is not needed from
                    // here on: `hard_compact_with` sizes its drop from a
                    // char-based estimate against `token_budget`, not from the
                    // observed count.
                    manager.update_observed_input_tokens(real_pre_tokens);
                    match manager.force_compact_with(&provider_messages, self.provider.clone()) {
                        Ok(()) => true,
                        Err(_) => match manager.hard_compact_with(&provider_messages) {
                            Ok(_) => {
                                self.sync_session_compaction_state_from_manager(&manager);
                                drop(manager);
                                self.reset_state_for_compaction_retry();

                                self.push_display_message(DisplayMessage::system(
                                    "✓ Context compacted (emergency). Retrying...".to_string(),
                                ));
                                return self
                                    .run_compaction_retry_turn(terminal, event_stream)
                                    .await;
                            }
                            Err(_) => false,
                        },
                    }
                }
            }
            Err(_) => false,
        };

        if !compact_started {
            return false;
        }

        // Wait for compaction to finish (up to 60s), reacting to Bus event
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        self.status = ProcessingStatus::RunningTool("compacting context...".to_string());
        let mut bus_rx = Bus::global().subscribe();

        loop {
            if std::time::Instant::now() >= deadline {
                self.push_display_message(DisplayMessage::error(
                    "Auto-compaction timed out.".to_string(),
                ));
                return false;
            }

            // Redraw UI while we wait
            let _ = terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, self));

            let compaction = self.registry.compaction();
            let done = if let Ok(mut manager) = compaction.try_write() {
                let provider_messages = self.materialized_provider_messages();
                if let Some(event) = manager.poll_compaction_event_with(&provider_messages) {
                    self.sync_session_compaction_state_from_manager(&manager);
                    self.handle_compaction_event(event);
                    true
                } else {
                    false
                }
            } else {
                false
            };

            if done {
                break;
            }

            // Wait for Bus notification or timeout (instead of sleep-polling)
            let timeout = tokio::time::sleep(Duration::from_secs(1));
            tokio::select! {
                _ = bus_rx.recv() => {}
                _ = timeout => {}
            }
        }

        self.push_display_message(DisplayMessage::system(
            "✓ Context compacted. Retrying...".to_string(),
        ));

        self.reset_state_for_compaction_retry();

        // Retry the turn
        self.run_compaction_retry_turn(terminal, event_stream).await
    }
}

/// Presentation only: classification here never controls retries or routing.
fn failure_guidance(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("insufficient_quota") || lower.contains("billing_hard_limit") {
        "Account quota is exhausted. Add quota or select another configured account with /account; then press F8. Session intact."
    } else if lower.contains("401")
        || lower.contains("invalid api key")
        || lower.contains("invalid_grant")
        || lower.contains("unauthorized")
    {
        "Credentials were rejected. Sign in again with /login, then press F8. Session intact."
    } else if lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate-control")
    {
        "Temporary request limit reached. Wait for the displayed cooldown, then press F8. Session intact."
    } else if lower.contains("empty response") || lower.contains("no content") {
        "The provider returned no usable answer. Press F8 to request the answer again. Session intact."
    } else if lower.contains("guardrail") || lower.contains("content_filter") {
        "The provider stopped this request under its safety rules. Review or rephrase the prompt before sending it again. Session intact."
    } else {
        "The request stopped. Press F8 to resume, or use /fix for recovery. Session intact."
    }
}

#[cfg(test)]
mod guidance_tests {
    use super::failure_guidance;
    #[test]
    fn failure_states_have_distinct_actionable_messages() {
        let snapshots = [
            (
                "insufficient_quota",
                "Account quota is exhausted. Add quota or select another configured account with /account; then press F8. Session intact.",
            ),
            (
                "401 unauthorized",
                "Credentials were rejected. Sign in again with /login, then press F8. Session intact.",
            ),
            (
                "429 rate limit",
                "Temporary request limit reached. Wait for the displayed cooldown, then press F8. Session intact.",
            ),
            (
                "empty response",
                "The provider returned no usable answer. Press F8 to request the answer again. Session intact.",
            ),
            (
                "guardrail",
                "The provider stopped this request under its safety rules. Review or rephrase the prompt before sending it again. Session intact.",
            ),
        ];
        for (error, expected) in snapshots {
            assert_eq!(failure_guidance(error), expected);
        }
    }
}
