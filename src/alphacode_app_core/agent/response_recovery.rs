use super::*;

/// Preserve a parsed server retry hint when converting a provider error into
/// the string consumed by the turn recovery classifier.
pub(crate) fn provider_error_text_for_recovery(error: &anyhow::Error) -> String {
    let message = format!("{error:#}");
    let retry_after_secs =
        crate::alphacode_provider_core::retry_after::retry_after_from_error(error)
            .map(|delay| {
                delay
                    .as_secs()
                    .saturating_add(u64::from(delay.subsec_nanos() > 0))
            })
            .filter(|seconds| *seconds > 0);
    error_text_with_retry_after(&message, retry_after_secs)
}

/// Attach an SSE retry hint in the same shape used by the provider response
/// body parser, so recovery honors the server's requested delay.
pub(crate) fn error_text_with_retry_after(message: &str, retry_after_secs: Option<u64>) -> String {
    match retry_after_secs.filter(|seconds| *seconds > 0) {
        Some(seconds) => format!("{message}\n\"retry_after_seconds\":{seconds}"),
        None => message.to_string(),
    }
}

impl Agent {
    fn parse_text_wrapped_tool_call(
        text: &str,
    ) -> Option<(String, String, serde_json::Value, String)> {
        let marker = "to=functions.";
        let marker_idx = text.find(marker)?;
        let after_marker = &text[marker_idx + marker.len()..];

        let mut tool_name_end = 0usize;
        for (idx, ch) in after_marker.char_indices() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                tool_name_end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        if tool_name_end == 0 {
            return None;
        }

        let tool_name = after_marker[..tool_name_end].to_string();
        let remaining = &after_marker[tool_name_end..];
        let mut fallback: Option<(String, String, serde_json::Value, String)> = None;

        for (brace_idx, ch) in remaining.char_indices() {
            if ch != '{' {
                continue;
            }
            let slice = &remaining[brace_idx..];
            let mut stream =
                serde_json::Deserializer::from_str(slice).into_iter::<serde_json::Value>();
            let parsed = match stream.next() {
                Some(Ok(value)) => value,
                Some(Err(_)) | None => continue,
            };
            let consumed = stream.byte_offset();
            if !parsed.is_object() {
                continue;
            }

            let prefix = text[..marker_idx].trim_end().to_string();
            let suffix = remaining[brace_idx + consumed..].trim().to_string();
            if suffix.is_empty() {
                return Some((prefix, tool_name.clone(), parsed, suffix));
            }
            if fallback.is_none() {
                fallback = Some((prefix, tool_name.clone(), parsed, suffix));
            }
        }

        fallback
    }

    pub(super) fn recover_text_wrapped_tool_call(
        &self,
        text_content: &mut String,
        tool_calls: &mut Vec<ToolCall>,
    ) -> bool {
        if !tool_calls.is_empty() || text_content.trim().is_empty() {
            return false;
        }

        let Some((prefix, tool_name, arguments, suffix)) =
            Self::parse_text_wrapped_tool_call(text_content)
        else {
            return false;
        };

        let mut sanitized = String::new();
        if !prefix.is_empty() {
            sanitized.push_str(&prefix);
        }
        if !suffix.is_empty() {
            if !sanitized.is_empty() {
                sanitized.push('\n');
            }
            sanitized.push_str(&suffix);
        }
        *text_content = sanitized;

        let call_id = format!("fallback_text_call_{}", id::new_id("call"));
        let recovered_total = RECOVERED_TEXT_WRAPPED_TOOL_CALLS
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        logging::warn(&format!(
            "[agent] Recovered text-wrapped tool call for '{}' ({}, total={})",
            tool_name, call_id, recovered_total
        ));
        let intent = ToolCall::intent_from_input(&arguments);
        tool_calls.push(ToolCall {
            id: call_id,
            name: tool_name,
            input: arguments,
            intent,
            thought_signature: None,
        });

        true
    }

    pub(crate) fn should_continue_after_stop_reason(stop_reason: &str) -> bool {
        let reason = stop_reason.trim().to_ascii_lowercase();
        if reason.is_empty() {
            return false;
        }

        if matches!(reason.as_str(), "stop" | "end_turn" | "tool_use") {
            return false;
        }

        reason.contains("incomplete")
            || reason.contains("max_output_tokens")
            || reason.contains("max_tokens")
            || reason.contains("length")
            || reason.contains("trunc")
            || reason.contains("commentary")
    }

    /// True when the provider's stop reason indicates a model-side
    /// guardrail/safety stop (e.g. Anthropic `refusal`), as opposed to a
    /// normal end-of-turn or truncation.
    pub(crate) fn is_guardrail_stop_reason(stop_reason: Option<&str>) -> bool {
        let Some(reason) = stop_reason else {
            return false;
        };
        let reason = reason.trim().to_ascii_lowercase();
        matches!(reason.as_str(), "refusal" | "content_filter" | "safety")
            || reason.contains("guardrail")
            || reason.contains("policy_violation")
    }

    /// Builds the user-facing notice for a turn that ended with no visible
    /// assistant output (no text, no tool calls). Returns `None` when the turn
    /// looks normal and no notice should be surfaced.
    pub(crate) fn provider_guardrail_notice(
        stop_reason: Option<&str>,
        visible_text_empty: bool,
        had_reasoning: bool,
    ) -> Option<String> {
        let guardrail = Self::is_guardrail_stop_reason(stop_reason);
        if !guardrail && !visible_text_empty {
            return None;
        }
        let reason_label = stop_reason
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("unknown");
        if guardrail {
            return Some(format!(
                "Provider guardrail stopped the response (stop_reason: {}). The model declined to answer this request. Rephrasing, narrowing the request, or providing more context may help.",
                reason_label
            ));
        }
        // Empty visible output with a non-guardrail stop reason: still surface,
        // since the user otherwise sees nothing at all. Do not assert a content
        // filter here: in practice this is usually a transient upstream failure
        // (a dropped or empty stream), not a provider guardrail (issue #672).
        let reasoning_hint = if had_reasoning {
            " after producing only internal reasoning"
        } else {
            ""
        };
        Some(format!(
            "The model ended its turn without any visible output{} (stop_reason: {}). The provider returned an empty response; this is usually a transient upstream failure rather than a content filter. Retrying the request may help.",
            reasoning_hint, reason_label
        ))
    }

    /// Log-event label for an empty final turn: real guardrail stops keep the
    /// `PROVIDER_GUARDRAIL` name, transient empty responses get their own so
    /// the two are separable in logs (issue #672).
    pub(crate) fn empty_turn_log_event(stop_reason: Option<&str>) -> &'static str {
        if Self::is_guardrail_stop_reason(stop_reason) {
            "PROVIDER_GUARDRAIL"
        } else {
            "PROVIDER_EMPTY_RESPONSE"
        }
    }
    /// Retry a whitespace-only final response that arrived right after tool
    /// results, by asking the model to produce the final answer. Shared by the
    /// non-streaming and streaming (mpsc) turn loops so their recovery
    /// behavior cannot drift (issue #672). Returns true when a continuation
    /// message was injected and the caller should re-issue the request.
    // The constant `MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS` lives on the
    // impl block in `turn_loops.rs` so it has exactly one definition. We just
    // reference it through `Self::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS`
    // from this file, so a future change to the value lives in one place.
    /// A clean, empty first reply can be a transient upstream failure.
    /// Repeat the unmodified prompt once, without writing a synthetic user
    /// message or retrying providers that may have run tools on their own.
    pub(super) fn retry_empty_user_reply(
        fresh_user_turn: bool,
        provider_manages_tools: bool,
        stop_reason: Option<&str>,
        retried: &mut bool,
    ) -> bool {
        if *retried || !fresh_user_turn || provider_manages_tools {
            return false;
        }
        let reason = stop_reason.unwrap_or_default().trim();
        if !reason.is_empty()
            && !reason.eq_ignore_ascii_case("stop")
            && !reason.eq_ignore_ascii_case("end_turn")
        {
            return false;
        }
        *retried = true;
        logging::warn("Empty provider response to a fresh user prompt. Retrying once.");
        true
    }

    pub(crate) fn maybe_continue_empty_post_tool_response(
        &mut self,
        visible_text_empty: bool,
        prompt_has_recent_tool_result: bool,
        stop_reason: Option<&str>,
        attempts: &mut u32,
    ) -> Result<bool> {
        if self.is_graceful_shutdown() || !visible_text_empty || !prompt_has_recent_tool_result {
            return Ok(false);
        }
        // A model-side refusal is deliberate; retrying it just burns tokens.
        if Self::is_guardrail_stop_reason(stop_reason) {
            return Ok(false);
        }
        if self.hunt_continuation_context().is_none() {
            self.budget_enforcer
                .checkpoint
                .account_interruption(attempts, Self::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS);
        }
        if *attempts >= Self::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS {
            return Ok(false);
        }
        *attempts += 1;
        logging::warn(&format!(
            "Provider returned whitespace-only final response after tool results (stop_reason={:?}); requesting final answer continuation (attempt {}/{})",
            stop_reason,
            attempts,
            Self::MAX_EMPTY_POST_TOOL_CONTINUATION_ATTEMPTS
        ));
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: "<system-reminder>The previous provider response was empty after tool results. Use the results above. If work remains, take the next authorized step. Otherwise answer concisely. Do not repeat completed actions.</system-reminder>".to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        self.session.save()?;
        Ok(true)
    }

    /// Detect transient provider / transport errors that are worth retrying
    /// the same turn for. The classifier is intentionally lenient: a false
    /// positive costs one extra "continue" round-trip, a false negative
    /// strands a long-running autonomous session on a transient blip.
    ///
    /// What is "transient"?
    /// - Any 5xx status (server-side overload / deploys / upstream issues).
    /// - 429 *only* when the body indicates a *rate limit* (not auth/credit).
    /// - Network/transport errors: TLS, EOF, "connection reset", "stream
    ///   error", "no data received", etc.
    /// - Explicit "overloaded" / "temporarily unavailable" markers.
    ///
    /// What is *not* transient?
    /// - 4xx other than 429: bad request, auth failure, payment required,
    ///   model not found, etc. Retrying these just burns time and quota.
    /// - "Empty response" / "guardrail" / "refusal": those are handled by
    ///   the other `maybe_continue_*` helpers, not by retrying the call.
    ///
    /// True when an error means "the provider is momentarily unable to serve
    /// this request", as opposed to "this request is wrong".
    ///
    /// This is the *in-turn* retry predicate. [`Self::is_transient_provider_error`]
    /// answers a different question ("is the transport broken?"), and
    /// [`crate::network_retry::classify_message`] only recognises connectivity
    /// faults. Neither covers the case that dominates live use of free and
    /// shared routes: HTTP 429 / 502 / 503 / 504 and the "temporarily busy"
    /// bodies gateways return when the upstream is saturated.
    ///
    /// Retrying those inside the running turn is the whole point: the user's
    /// request is still queued in the turn, so backing out to the prompt and
    /// waiting for a human to press Enter converts a transient upstream blip
    /// into a manual chore. Observed live: a single busy window produced
    /// `Provider is temporarily busy. Retry later or use /model to switch.`
    /// and the session sat idle until the user typed "ok" four times.
    ///
    /// Deliberately excluded:
    /// - hard quota errors (out of credit: waiting cannot help),
    /// - non-retryable 4xx (the same request will fail identically),
    /// - content-policy rejections,
    /// - an exhausted provider retry budget (a nested retry loop),
    /// - credential failures (handled by the circuit breaker).
    pub(crate) fn is_provider_busy_error(error: &str) -> bool {
        use crate::alphacode_provider_core::retry::{embedded_http_status, is_hard_quota_error};

        let lower = error.to_ascii_lowercase();
        if crate::alphacode_provider_core::retry::stream_retry_exhausted(error)
            || is_hard_quota_error(&lower)
            || Self::is_guardrail_stop_reason(Some(&lower))
            || is_content_policy_rejection(&lower)
            || crate::provider::error_looks_like_credential_failure(error)
        {
            return false;
        }

        // Status is authoritative when the error carries one.
        if let Some(code) = embedded_http_status(&lower) {
            return matches!(code, 408 | 425 | 429 | 500 | 502 | 503 | 504 | 529);
        }

        // Some gateways only put the condition in the prose.
        let markers = [
            "temporarily busy",
            "temporarily unavailable",
            "overloaded",
            "rate limit",
            "rate limited",
            "too many requests",
            "provider is busy",
            "try again shortly",
            "try again later",
            "service unavailable",
            "bad gateway",
            "gateway timeout",
            // Bare 5xx prose with no status digits: streamed error events
            // often carry only the reason phrase ("Internal server
            // error"), and missing it here killed a 101-minute turn
            // with no retry at all.
            "internal server error",
            "server error",
            "upstream error",
            "upstream unavailable",
        ];
        markers.iter().any(|marker| lower.contains(marker))
    }

    pub(crate) fn is_transient_provider_error(error: &str) -> bool {
        if crate::alphacode_provider_core::retry::stream_retry_exhausted(error) {
            return false;
        }
        let lower = error.to_ascii_lowercase();
        if crate::alphacode_provider_core::retry::is_hard_quota_error(&lower) {
            return false;
        }

        // An explicit non-retryable 4xx status means the server
        // rejected this exact request (bad request, auth, not
        // found, ...). Check it before the transport/overload
        // heuristics: the OpenAI-compatible error format embeds
        // both "chat request failed" and a "timeout: Ns"
        // diagnostic line, which those classifiers would
        // otherwise misread as a transient fault — turning a
        // permanent 400 into a six-attempt retry loop that also
        // injects a duplicate "[System reminder ...]" message
        // into the conversation on every retry.
        if let Some(code) = crate::alphacode_provider_core::retry::embedded_http_status(&lower)
            && (400..500).contains(&code)
            && !matches!(code, 408 | 409 | 429)
        {
            return false;
        }

        // An HTTP 429 is also used by some gateways for content-policy
        // rejections. A diagnostic timeout is not evidence that retrying the
        // same rejected request will help.
        if crate::alphacode_provider_core::retry::embedded_http_status(&lower) == Some(429)
            && is_content_policy_rejection(&lower)
        {
            return false;
        }

        // The pre-flight context guard fails fast before the
        // request is sent; the identical request can never
        // succeed until the prompt shrinks or the server context
        // grows, so it is never transient even though its
        // diagnostic line embeds "timeout: Ns".
        if lower.contains("request exceeds context") {
            return false;
        }

        if crate::alphacode_provider_core::turn_stream::is_recoverable_tool_stream_error(error) {
            return true;
        }

        // Reuse the transport-layer classifier so the two paths agree on
        // what counts as retryable. That covers EOF, "stream error",
        // "connection reset", TLS BadRecordMac, etc.
        if crate::alphacode_provider_core::is_transient_transport_error(&lower) {
            return true;
        }

        // 5xx server errors: the upstream is failing, retry is appropriate.
        if contains_5xx_status(&lower) {
            return true;
        }

        // 429 with rate-limit language. The body in question typically reads
        // "Too Many Requests" or includes "rate limit" / "rate-limited". 429
        // without those words is more often an upstream-provider-specific
        // error code (e.g. OpenRouter's "data policy" or "moderation" 429)
        // where retrying the same call will fail identically.
        if contains_429_with_rate_limit(&lower) {
            return true;
        }

        // Bare 5xx reason phrases with no embedded status digits.
        // Streamed error events frequently carry only this prose; the
        // failover classifier already treats it as transient, and the
        // in-turn predicate must agree or the turn dies unretried.
        if [
            "internal server error",
            "bad gateway",
            "gateway timeout",
            "service unavailable",
            "server error",
            "upstream error",
            "upstream unavailable",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            return true;
        }

        // Free-form provider overload messages. These are common on
        // OpenRouter's free tier and Anthropic's overloaded models.
        if lower.contains("overloaded")
            || lower.contains("temporarily unavailable")
            || lower.contains("upstream provider")
            || lower.contains("try again")
            || (lower.contains("retry") && lower.contains("shortly"))
        {
            return true;
        }

        false
    }

    /// Commit the partial assistant output (readable text + reasoning) that
    /// streamed before a mid-stream provider failure, so an automatic retry
    /// resumes from the exact point the stream died instead of restarting the
    /// whole response - or worse, stalling until the user types "continue" by
    /// hand (the free-gateway "could not complete the streamed response" case).
    ///
    /// Incomplete tool calls are dropped: their JSON arguments were cut
    /// mid-generation and cannot be executed. The continuation reminder
    /// injected alongside this commit asks the model to re-emit the call.
    /// OpenAI encrypted reasoning items are dropped for the same reason - they
    /// are regenerated by the continuing stream.
    ///
    /// Returns `true` when anything was committed.
    pub(crate) fn commit_partial_stream_for_continuation(
        &mut self,
        text_content: &mut String,
        reasoning_content: &mut String,
        tool_calls: &mut Vec<ToolCall>,
        provider_name: &str,
        store_reasoning_content: bool,
    ) -> bool {
        let has_text = !text_content.trim().is_empty();
        let has_reasoning = !reasoning_content.trim().is_empty();
        if !has_text && !has_reasoning && tool_calls.is_empty() {
            return false;
        }

        let committed_chars = text_content.chars().count() + reasoning_content.chars().count();
        let mut content_blocks = Vec::new();
        if has_text {
            content_blocks.push(ContentBlock::Text {
                text: std::mem::take(text_content),
                cache_control: None,
            });
        }
        if has_reasoning {
            // The stream died, so a provider signature can no longer be
            // replayed; keep the readable trace only.
            crate::message::push_reasoning_blocks(
                &mut content_blocks,
                provider_name,
                reasoning_content,
                None,
                store_reasoning_content,
            );
            reasoning_content.clear();
        }
        tool_calls.clear();

        if content_blocks.is_empty() {
            return false;
        }
        self.add_message_ext(Role::Assistant, content_blocks, None, None);
        logging::warn(&format!(
            "[agent] Preserved partial stream output ({committed_chars} chars)"
        ));
        self.persist_session_best_effort("partial provider stream");
        true
    }

    /// Auto-continue the current turn after a transient provider error.
    ///
    /// Reuses the existing conversation unless partial assistant output was
    /// committed and the model needs a continuation cue. Transient errors are
    /// retried at a fixed 3s interval, up to 30 consecutive recoveries. A
    /// successful response replenishes that budget. The turn stays cancellable
    /// while waiting; non-transient errors stop immediately.
    ///
    /// Returns `Ok(None)` (i.e. *do not* retry) for non-transient errors and
    /// for an exhausted nested provider retry. Both cases log a clear reason
    /// so a future operator can tell "the user hit a hard 4xx" from "the
    /// provider retried internally until it gave up".
    /// Returns `Ok(Some(delay_secs))` when the error is transient and the
    /// caller should sleep `delay_secs` then retry the exact same request.
    /// The delay is computed exactly once here so the system-reminder text,
    /// the status line, and the actual sleep always agree (previously the
    /// caller recomputed with fresh jitter and showed 10s while sleeping
    /// 11s, and duplicate attempt counters appeared across loops).
    pub(crate) fn maybe_continue_after_provider_error(
        &mut self,
        error: &str,
        attempts: &mut u32,
    ) -> Result<Option<u64>> {
        let Some(delay) =
            provider_error_continuation_delay(error, &self.provider.display_name(), attempts)
        else {
            return Ok(None);
        };
        // Count the recovery so the status line can show the session rode
        // out a transient blip instead of the user assuming a hang.
        super::note_provider_error_auto_recovered();
        // The error paths commit any usable partial output before calling
        // recovery. If the prompt or tool result is still the last message,
        // another message would only change the request prefix.
        let tool_reminder =
            crate::alphacode_provider_core::turn_stream::tool_argument_recovery_reminder(error);
        let already_reminded = tool_reminder.is_some_and(|reminder| {
            self.session.messages.last().is_some_and(|message| {
                message.role == Role::User
                    && matches!(message.content.as_slice(),
                    [ContentBlock::Text { text, .. }] if text == reminder)
            })
        });
        if !already_reminded
            && (tool_reminder.is_some()
                || self
                    .session
                    .messages
                    .last()
                    .is_some_and(|message| message.role == Role::Assistant))
        {
            self.add_message_with_display_role(
                Role::User,
                vec![ContentBlock::Text {
                    text: tool_reminder.unwrap_or("<system-reminder>The previous response was interrupted. Continue from the partial response without repeating completed work.</system-reminder>").to_string(),
                    cache_control: None,
                }],
                Some(StoredDisplayRole::System),
            );
            self.session.save()?;
        }
        Ok(Some(delay))
    }

    fn continuation_prompt_for_stop_reason(attempt: u32) -> String {
        // Provider stop strings may include verbose diagnostics. Keep those
        // in logs and send only the recovery instruction to the model.
        let guidance = if attempt <= 1 {
            "Continue exactly where you left off. Skip recaps and completed actions."
        } else {
            "Resume at the cutoff. Use shorter sections and omit recaps. Split remaining large operations into independently useful steps."
        };
        format!(
            "<system-reminder>your previous response ended before completion. {guidance} If a tool action was interrupted, confirm its state before repeating it.</system-reminder>"
        )
    }

    pub(crate) fn maybe_continue_incomplete_response(
        &mut self,
        stop_reason: Option<&str>,
        attempts: &mut u32,
    ) -> Result<bool> {
        let Some(stop_reason) = stop_reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        else {
            return Ok(false);
        };

        if self.is_graceful_shutdown()
            || Self::is_guardrail_stop_reason(Some(stop_reason))
            || !Self::should_continue_after_stop_reason(stop_reason)
        {
            return Ok(false);
        }

        if self.hunt_continuation_context().is_none() {
            self.budget_enforcer
                .checkpoint
                .account_interruption(attempts, Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS);
        }
        if *attempts >= Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS {
            logging::warn(&format!(
                "Response ended with stop_reason='{}' after {} continuation attempts; returning partial output",
                stop_reason, attempts
            ));
            return Ok(false);
        }

        *attempts += 1;
        logging::warn(&format!(
            "Response ended with stop_reason='{}'; requesting continuation (attempt {}/{})",
            stop_reason,
            attempts,
            Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS
        ));

        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: Self::continuation_prompt_for_stop_reason(*attempts),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        self.session.save()?;
        Ok(true)
    }

    /// The caller reached a terminal provider response with no tool calls.
    /// Recover from actionable task state in every reply language.
    pub(crate) fn visible_text_announces_missing_tool_call(
        text: &str,
        work_remaining: bool,
    ) -> bool {
        crate::todo::turn_needs_continuation(text, work_remaining)
    }

    /// Whether the session's own task state says the work is unfinished:
    /// the todo list holds an item still pending or in progress whose
    /// blockers are all completed. This is the structural "the task is not
    /// done" signal the announced-action detector combines with the reply's
    /// shape, so the decision needs no understanding of the reply's
    /// language. A session with no readable todo list reports no remaining
    /// work — absence of a plan is not by itself proof of a stall (the
    /// challenge path handles no-plan sessions separately).
    pub(crate) fn session_work_remaining(&self) -> bool {
        let todos_remaining = crate::todo::load_todos(&self.session.id)
            .map(|todos| super::challenge_context::has_actionable_todo(&todos))
            .unwrap_or(false);
        // An active hunt with open leads/untested coverage is remaining
        // work even when the model never created todos — the scaffold it
        // skipped must not become its exit.
        todos_remaining
            || self
                .hunt_continuation_context()
                .is_some_and(|context| context.has_open_work())
    }

    /// Hunt goal-persistence verdict for a terminal reply, if this
    /// session is an active hunt and the reply's stop shape is
    /// non-terminal (announced continuation, permission/option question
    /// with an actionable path, question over open work, or unaccounted
    /// coverage exhaustion). `None` outside a hunt or when the reply may
    /// legitimately end the turn.
    fn hunt_stop(
        &self,
        visible_text: &str,
    ) -> Option<(
        crate::todo::HuntStopReason,
        crate::todo::HuntContinuationContext,
    )> {
        if self.is_graceful_shutdown() {
            return None;
        }
        let context = self.hunt_continuation_context()?;
        // A coverage-exhausted claim is accounted for by the durable audit
        // artifact as well as by the reply itself. Requiring the accounting
        // in the chat message pushed the blocked/dead-end inventory into
        // every user-facing summary; the ledger is where it belongs.
        // Accounting permits a stop only when nothing actionable
        // remains; a stale or fresh gaps.md never overrides
        // exercisable cells.
        if context.actionable() == 0
            && self.ledger_has_coverage_accounting()
            && !crate::todo::text_announces_continuation(visible_text)
            && !crate::todo::text_ends_with_question(visible_text)
        {
            return None;
        }
        let reason = crate::todo::hunt_turn_needs_continuation(visible_text, &context)?;
        Some((reason, context))
    }

    /// Ask for the tool call the previous response only described.
    ///
    /// Same shape as [`Self::maybe_continue_stranded_tool_use`] but triggered by
    /// the visible text rather than the provider's stop reason.
    pub(crate) fn maybe_continue_announced_tool_call(
        &mut self,
        visible_text: &str,
        attempts: &mut u32,
    ) -> Result<bool> {
        // Ordinary tasks use the progress-aware deferred-work handler in
        // both turn loops. Running both gates would spend two independent
        // retry budgets on the same signal and delay changing approach.
        if self.is_graceful_shutdown() || self.hunt_continuation_context().is_none() {
            return Ok(false);
        }
        // Hunt persistence first: an announced continuation ("I'm
        // continuing the hunt — no more stopping") or a permission
        // question over open leads is non-terminal even though the
        // generic gate exempts trailing questions. Same budget as every
        // other continuation here — persistence within budget.
        if let Some((reason, context)) = self.hunt_stop(visible_text) {
            if *attempts >= Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS {
                logging::warn(
                    "Hunt reply is non-terminal but the continuation budget is exhausted; ending turn with state flushed",
                );
                self.session.save()?;
                return Ok(false);
            }
            *attempts += 1;
            logging::warn(&format!(
                "Hunt reply announced continuation or asked over open work ({reason:?}); requesting the next tool call (attempt {}/{})",
                attempts,
                Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS
            ));
            self.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: crate::todo::build_hunt_continuation_message(reason, &context),
                    cache_control: None,
                }],
            );
            self.session.save()?;
            return Ok(true);
        }
        if !Self::visible_text_announces_missing_tool_call(
            visible_text,
            self.session_work_remaining(),
        ) {
            return Ok(false);
        }
        if *attempts >= Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS {
            logging::warn(
                "Response announced a tool call but emitted none after the continuation budget; ending turn",
            );
            return Ok(false);
        }
        *attempts += 1;
        logging::info(&format!(
            "Response announced a next step in text but made no tool call; requesting the call (attempt {}/{})",
            attempts,
            Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS
        ));
        self.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "[System reminder: your last message described the next action but did not emit a tool call, so nothing ran. Emit the tool call now instead of describing it, then continue the task. Do not repeat completed work.]"
                    .to_string(),
                cache_control: None,
            }],
        );
        self.session.save()?;
        Ok(true)
    }

    /// Whether the visible reply reports the task as unfinished and defers
    /// the rest (a checkpoint summary) instead of completing it. The marker
    /// list lives in `crate::todo::text_defers_remaining_work` so the TUI
    /// auto-poke decision applies the exact same test at turn end.
    #[cfg(test)]
    pub(crate) fn visible_text_defers_remaining_work(text: &str) -> bool {
        crate::todo::text_defers_remaining_work(text)
    }

    /// Ask the model to keep working when its reply reports partial or
    /// deferred work and then stops. Same shape as
    /// [`Self::maybe_continue_announced_tool_call`], but triggered by the
    /// reply's own status/next-steps content rather than an announced tool
    /// call: a model that works in prose chunks and summarizes each chunk
    /// ("Status: PARTIAL — ... Next steps (not done): ...") otherwise ends
    /// every turn at a checkpoint and waits for the user to say "continue".
    pub(crate) fn maybe_continue_deferred_work(
        &mut self,
        visible_text: &str,
        attempts: &mut u32,
    ) -> Result<bool> {
        if super::work_checkpoint::standalone_turn(&self.session.messages) {
            return Ok(false);
        }
        let hunt_stop = self.hunt_stop(visible_text);
        if self.is_graceful_shutdown()
            || (hunt_stop.is_none()
                && !crate::todo::turn_needs_continuation(
                    visible_text,
                    self.session_work_remaining(),
                ))
        {
            return Ok(false);
        }
        // Progress renews the deferred-work budget in hunts too:
        // capping persistence instead of no-progress is what ended
        // productive hunts at checkpoint summaries.
        self.budget_enforcer.checkpoint.credit_progress(attempts);
        if *attempts >= Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS {
            logging::warn(
                "Response reported deferred work but the continuation budget is exhausted; ending turn",
            );
            return Ok(false);
        }
        *attempts += 1;
        logging::warn(&format!(
            "Response reported partial or deferred work and stopped; requesting continuation (attempt {}/{})",
            attempts,
            Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS
        ));
        let text = match hunt_stop {
            Some((reason, context)) => {
                crate::todo::build_hunt_continuation_message(reason, &context)
            }
            None if crate::todo::text_ends_with_question(visible_text) => {
                let guidance = if *attempts == 1 {
                    "Use the user's existing directions and a reversible default for routine choices. Continue the next authorized step without asking whether to proceed."
                } else {
                    "Do not repeat the question. Check the existing instructions and results for an answer. If a decision is still missing, mark only dependent tasks blocked and advance an independent step."
                };
                format!(
                    "<system-reminder>your last message ended with a question while work remains. {guidance} Never infer approval for costs, scope changes or irreversible actions. If nothing else can proceed, state the blocker and the one decision needed.</system-reminder>"
                )
            }
            None if *attempts > 1 => "<system-reminder>the last approach did not finish the task. Identify the exact obstacle, try a different authorized approach or advance an independent open item. Do not restart existing jobs. Ask only for a missing decision, required permission or unavailable input. If blocked, state what is needed and what remains.</system-reminder>".to_string(),
            None => "<system-reminder>your last message deferred work or promised continued monitoring, but the turn ended without a tool call. Continue authorized work now. If the user asked you to watch an existing job to a result, wait or poll that job in this turn, using its existing ID or source. For an explicit unattended monitoring request, register a supported wake if one does not already exist and report the actual ID, target, and next wake. Do not duplicate an existing job or claim a wake has fired before verifying it. Report the verified outcome or the specific blocker.</system-reminder>"
                .to_string(),
        };
        let display_role = text
            .starts_with("<system-reminder>")
            .then_some(StoredDisplayRole::System);
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text,
                cache_control: None,
            }],
            display_role,
        );
        self.session.save()?;
        Ok(true)
    }

    /// User-facing notice for a turn that is ending even though the reply
    /// itself describes unfinished work (an announced next step or a
    /// deferral summary) — reached only after every continuation helper has
    /// declined. This alone does not establish why continuation stopped.
    /// Returns `None` for ordinary completed replies so a normal turn end
    /// stays silent.
    pub(crate) fn work_remaining_notice(
        visible_text: &str,
        work_remaining: bool,
    ) -> Option<String> {
        if crate::todo::turn_needs_continuation(visible_text, work_remaining) {
            Some(
                "Work remains unfinished. The checkpoint is saved. Use /poke or Continue to resume from the saved task state."
                    .to_string(),
            )
        } else {
            None
        }
    }

    pub(crate) fn is_stranded_tool_use_stop(stop_reason: Option<&str>) -> bool {
        stop_reason
            .map(str::trim)
            .map(|reason| {
                reason.eq_ignore_ascii_case("tool_use") || reason.eq_ignore_ascii_case("tool_calls")
            })
            .unwrap_or(false)
    }

    pub(crate) fn maybe_continue_stranded_tool_use(
        &mut self,
        stop_reason: Option<&str>,
        attempts: &mut u32,
    ) -> Result<bool> {
        if self.is_graceful_shutdown() || !Self::is_stranded_tool_use_stop(stop_reason) {
            return Ok(false);
        }
        if self.hunt_continuation_context().is_none() {
            self.budget_enforcer
                .checkpoint
                .account_interruption(attempts, Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS);
        }
        if *attempts >= Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS {
            logging::warn(&format!(
                "Provider reported stop_reason='tool_use' with no parsed tool call after {} continuation attempts; ending turn",
                attempts
            ));
            return Ok(false);
        }
        *attempts += 1;
        logging::warn(&format!(
            "Provider reported stop_reason='tool_use' but no tool call was parsed; requesting continuation (attempt {}/{})",
            attempts,
            Self::MAX_INCOMPLETE_CONTINUATION_ATTEMPTS
        ));
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: "<system-reminder>your previous response ended with stop_reason \"tool_use\" but no tool call arrived. Nothing was executed. Re-issue the tool call you intended, do not repeat completed work, and continue the task.</system-reminder>"
                    .to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        self.session.save()?;
        Ok(true)
    }

    pub(super) fn filter_truncated_tool_calls(
        &mut self,
        stop_reason: Option<&str>,
        tool_calls: &mut Vec<ToolCall>,
        _assistant_message_id: Option<&String>,
    ) {
        let stop_reason = stop_reason.unwrap_or("");
        if !Self::should_continue_after_stop_reason(stop_reason) {
            return;
        }

        let before = tool_calls.len();
        tool_calls.retain(|tc| !tc.input.is_null());
        let discarded = before - tool_calls.len();
        if discarded > 0 && tool_calls.is_empty() {
            logging::warn(&format!(
                "Discarded {} tool call(s) with null input (truncated by {}); requesting continuation",
                discarded,
                if stop_reason.is_empty() {
                    "unknown"
                } else {
                    stop_reason
                }
            ));
        }
    }
}
/// Match an HTTP 5xx status embedded anywhere in the (already lowercased)
/// error string. The match is bounded by non-digit boundaries so model
/// versions like "gpt-5" or "claude-3-5" do not register as status codes.
fn contains_5xx_status(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let want: &[&str] = &[
        "500", "501", "502", "503", "504", "507", "520", "521", "522", "523", "524", "525", "526",
        "527", "529",
    ];
    for needle in want {
        for (start, _) in lower.match_indices(*needle) {
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
            let end = start + needle.len();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

/// 429 with rate-limit language. The classifier must be conservative: 429
/// without rate-limit words usually means a different upstream error (data
/// policy, moderation), and the user has explicitly asked us not to retry
/// those.
fn contains_429_with_rate_limit(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut found_429 = false;
    for (start, _) in lower.match_indices("429") {
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let end = start + 3;
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        if before_ok && after_ok {
            found_429 = true;
            break;
        }
    }
    if !found_429 {
        return false;
    }
    lower.contains("rate limit")
        || lower.contains("rate-limit")
        || lower.contains("rate_limited")
        || lower.contains("too many requests")
        || lower.contains("temporarily rate-limited")
        || lower.contains("retry shortly")
        || lower.contains("retry-after")
        || lower.contains("retry_after")
        || lower.contains("rate limits")
        || lower.contains("ratelimit")
        || lower.contains("throttl")
        || lower.contains("quota exceeded")
}

/// Extract `retry_after_seconds` from an OpenRouter-style error response.
///
/// OpenRouter embeds the retry delay in the JSON response body, e.g.
/// `"retry_after_seconds":60`. When present, the caller should sleep for
/// that duration before retrying to avoid burning through the retry budget
/// on retries that are guaranteed to fail.
///
/// Returns `None` when no explicit retry-after is found (caller should
/// use exponential backoff as a fallback).
#[allow(dead_code)]
pub(crate) fn extract_retry_after_secs(error: &str) -> Option<u64> {
    crate::alphacode_provider_core::retry_after::retry_after_seconds_from_text(error)
}

/// Does this error read as a provider/moderator content-policy rejection of
/// the *message*, rather than a malformed request?
///
/// These arrive under several shapes: OpenAI-style 400s carrying
/// `content_policy_violation`, OpenRouter 429s whose only vocabulary is
/// "Data policy" / moderation, older "enhance your calm" gateways, and
/// Anthropic `output refusal` stops. The common property is that the failure
/// is model-policy dependent, not request-shape dependent, so the useful
/// recovery is a different upstream (different policy), not a fixed payload.
pub(crate) fn is_content_policy_rejection(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    // Strong vocabulary only: every needle here is the kind of phrase a
    // moderation layer emits, and none is likely to appear in an ordinary
    // validation error (a stray field name, a file path, a model id).
    const NEEDLES: &[&str] = &[
        "content policy",
        "content_policy",
        "contentpolicy",
        "usage policy",
        "usage_policy",
        "data policy",
        "moderation",
        "moderated",
        "moderator",
        "safety system",
        "safety filter",
        "harmful content",
        "malicious content",
        "disallowed content",
        "prohibited content",
        "inappropriate content",
        "violates our",
        "violate our",
        "policy violation",
        "policy-violating",
        "output refusal",
        "guardrail",
        "flagged as harmful",
        "flagged by our",
        "probable misuse",
        "enhance your calm",
    ];
    NEEDLES.iter().any(|needle| lower.contains(needle))
}

/// A short, user-facing explanation for a hard (non-recoverable) provider
/// failure. The raw provider error stays in the log; the explanation tells
/// the user what class of failure it was and what actually helps.
/// Wrap the turn-final provider error so the user sees a short, actionable
/// explanation ahead of the raw provider payload.
///
/// Recovery has already given up by the time this runs, so the only thing
/// left is making the failure legible: the provider's own body often reads
/// as a bare "status: 400 bad request" with an opaque JSON fragment, and the
/// fix the user needs (switch model, /compact, /doctor) is not in it.
pub(crate) fn annotate_final_turn_error(error: anyhow::Error, error_text: &str) -> anyhow::Error {
    if let Some(explanation) = explain_hard_provider_error(error_text) {
        push_bad_request_toast_if_applicable(error_text, is_content_policy_rejection(error_text));
        return anyhow::anyhow!("{explanation}\n\nDiagnostic detail:\n{error_text}");
    }
    // Content-policy language in a body without an embedded status (streamed
    // refusals) still deserves the friendly line.
    if is_content_policy_rejection(error_text) {
        push_bad_request_toast_if_applicable(error_text, true);
        return anyhow::anyhow!(
            "The upstream model refused this request under its content policy.\nWhat helps: switch to a different model (Ctrl+O or `/model`), or rephrase the request.\n\nDiagnostic detail:\n{error_text}"
        );
    }
    if Agent::is_transient_provider_error(error_text)
        || crate::alphacode_provider_core::retry::stream_retry_exhausted(error_text)
    {
        return error.context(
            "The provider hit a transient server-side failure and automatic recovery could not complete. Your conversation and completed tool results are saved — send a continuation message in this session to resume from where it stopped instead of restarting the task.",
        );
    }
    error
}

/// Surface a hard-400 toast (best-effort). The toast helper is a no-op in
/// headless contexts, so this is safe from any turn path.
fn push_bad_request_toast_if_applicable(error_text: &str, policy_rejection: bool) {
    let kind = if policy_rejection {
        crate::alphacode_tui::tui::ui_error_toast::BadRequestKind::ContentPolicy
    } else {
        crate::alphacode_tui::tui::ui_error_toast::BadRequestKind::from_error_text(error_text)
    };
    if kind != crate::alphacode_tui::tui::ui_error_toast::BadRequestKind::ContentPolicy {
        // A plain 400 without policy or overflow vocabulary is a
        // configuration problem; only toast it when the error carries the
        // identifying status. Streamed refusals without a status skip it —
        // the guardrail notice already covers that path.
        if let Some(400) = crate::alphacode_provider_core::retry::embedded_http_status(
            &error_text.to_ascii_lowercase(),
        ) {
            crate::alphacode_tui::tui::ui_error_toast::push_bad_request("Provider", kind);
        }
    } else {
        crate::alphacode_tui::tui::ui_error_toast::push_bad_request("Provider", kind);
    }
}

pub(crate) fn explain_hard_provider_error(error: &str) -> Option<String> {
    let lower = error.to_ascii_lowercase();
    let status = crate::alphacode_provider_core::retry::embedded_http_status(&lower)?;
    let first_line = error.lines().next().unwrap_or(error).trim().to_string();
    let explanation = match status {
        400 => {
            if is_content_policy_rejection(error) {
                "The upstream model refused this request under its content policy (HTTP 400).\nWhat helps: switch to a different model (Ctrl+O or `/model`), or rephrase the request. Diagnostic detail logged above.".to_string()
            } else if crate::alphacode_provider_core::error_classification::is_context_limit_error(error) {
                "HTTP 400: this payload is larger than the model's context window.\nRun `/compact` to shrink the session history, or /doctor to check the model's context size.".to_string()
            } else if crate::alphacode_provider_core::error_classification::is_alphacloud_bad_request(error) {
                "AlphaCloud rejected this request (HTTP 400). Use the offered fallback or /model to resend on a different route.".to_string()
            } else {
                "HTTP 400: the provider rejected the request. Review the provider response below and check the endpoint with /doctor.".to_string()
            }
        }
        401 => explain_unauthorized(error, &lower),
        402 => "HTTP 402 (payment required): the account is out of credit-days or plan quota. Add your own provider key in `~/.alphacode/keys.toml` to bypass shared-key limits.".to_string(),
        403 => "HTTP 403 (forbidden): the upstream refuses this account or key for this model — usually region/permission restrictions or a blocked key.".to_string(),
        404 => "HTTP 404 (not found): no route for this model id on this endpoint. `/model` and pick an available model, or check the base URL in config.".to_string(),
        422 => "HTTP 422 (unprocessable): the request is syntactically valid but semantically rejected — often an invalid tool-call argument shape. Retrying with the corrected argument usually works.".to_string(),
        500 | 502 | 503 | 504 | 529 => format!(
            "HTTP {status}: the provider hit a transient server-side failure and automatic recovery could not complete.              Your conversation and completed tool results are saved in this session — send a continuation message to resume from where it stopped instead of restarting the task.              If it repeats, switch model/provider or check /doctor."
        ),
        _ => return None,
    };
    Some(format!("{explanation}\n\nUpstream says: {first_line}"))
}

/// Explain a 401.
///
/// The generic case is "the key was rejected". Some gateways say something
/// more specific, and the difference matters to the user: AgentRouter (and
/// the other new-api-style gateways) answer a key they do not recognise with
/// `unauthorized_client_error` / "unauthorized client detected", which reads
/// like a network or model problem but is purely an authentication problem —
/// switching models or retrying cannot help, only a working key can.
fn explain_unauthorized(error: &str, lower: &str) -> String {
    if lower.contains("unauthorized_client_error") || lower.contains("unauthorized client detected")
    {
        let source = if lower.contains("agentrouter") {
            "AgentRouter"
        } else {
            "The gateway"
        };
        return format!(
            "HTTP 401 (unauthorized): {source} rejected this request as coming from an unauthorized client.\n\
             The API key was not accepted — it is wrong, revoked, expired, or was issued for a different service.\n\
             This is not a model problem: every model on this endpoint fails the same way, so retrying or switching models will not help.\n\
             Create a fresh key (AgentRouter: https://agentrouter.org/console/token), store it with `/login` or `/keys`, and retry."
        );
    }
    // Deliberate fall-through (W-37): the generic 401 explanation below
    // does not need the raw error text — the provider-specific cases were
    // handled above — so `error` is intentionally unused here, not
    // accidentally swallowed.
    let _ = error;
    "HTTP 401 (unauthorized): the API key was rejected, expired, or is missing. Run `/login` or `/keys` to refresh credentials.".to_string()
}

/// Compute a retry delay for a transient provider error, preferring the
/// provider's explicit `retry_after_seconds` hint and falling back to
/// exponential backoff with jitter.
///
/// Default backoff is capped at 180 seconds. Explicit provider cooldowns are
/// preserved and waited by the turn's cancellable retry path.
/// Rate-limit (429) errors get a wider backoff than other transient errors
/// because retrying too soon is almost guaranteed to fail again and wastes
/// the rate-limit budget on retries.
///
/// Backoff schedules:
/// - Rate-limit (429): 10s, 20s, 40s, 80s, 160s, 180s (capped)
/// - Other transient:  5s, 10s, 20s, 40s, 80s, 160s (capped at 180s)
#[allow(dead_code)]
pub(crate) fn retry_delay_for_error(error: &str, attempt: u32) -> u64 {
    if let Some(secs) = extract_retry_after_secs(error) {
        // The turn owns cancellable long waits. Never shorten an explicit
        // deadline here, including non-429 service cooldowns.
        return secs;
    }
    use rand::Rng;
    let is_rate_limit = {
        let lower = error.to_ascii_lowercase();
        lower.contains("429")
            || lower.contains("rate limit")
            || lower.contains("too many requests")
            || lower.contains("throttl")
    };
    // Rate-limit errors use a 10s base to give providers more breathing room.
    // Other transient errors use a 5s base.
    let base_secs: u64 = if is_rate_limit { 10 } else { 5 };
    let base = base_secs.saturating_mul(1u64 << attempt.min(5));
    let jittered = (base as f64 * rand::rng().random_range(0.8..1.2)) as u64;
    jittered.max(base_secs).min(180)
}

/// Shared turn-level recovery decision. Keeps the interactive and agent loops on
/// the same classifier and delay. `retry-after` hints are deliberately not
/// honoured here: a server can advertise a cooldown longer than the turn should
/// live, and the fixed short interval lets the caller re-check instead.
pub(crate) fn provider_error_continuation_delay(
    error: &str,
    _provider_name: &str,
    attempts: &mut u32,
) -> Option<u64> {
    if crate::alphacode_provider_core::retry::stream_retry_exhausted(error)
        || crate::alphacode_provider_core::error_classification::is_alphacloud_bad_request(error)
        || !Agent::is_transient_provider_error(error)
    {
        return None;
    }
    // Count consecutive failures only. A completed provider response resets
    // the caller's counter so an earlier outage cannot exhaust a later one.
    // Keep turn-level recovery within the configured stream retry ceiling.
    let budget = crate::alphacode_provider_core::retry::stream_max_attempts();
    if *attempts >= budget {
        logging::warn(&format!(
            "Transient provider error retry limit reached after {} attempts: {}",
            attempts, error
        ));
        return None;
    }
    *attempts += 1;
    let attempt = *attempts;

    let delay = 3;
    logging::warn(&format!(
        "Transient provider error; waiting {}s before retrying (attempt {}): {}",
        delay,
        attempt,
        error.lines().next().unwrap_or(error).trim()
    ));
    Some(delay)
}

/// Module-level access to [`Agent::is_provider_busy_error`].
///
/// The TUI owns the in-turn streaming loop for local sessions, so it needs the
/// same verdict the agent uses. Exposing one function keeps the two layers from
/// drifting (the agent retrying while the TUI silently gives up).
pub(crate) fn is_provider_busy_error(error: &str) -> bool {
    Agent::is_provider_busy_error(error)
}

#[cfg(test)]
mod recovery_fixture_tests {
    use super::*;

    #[test]
    fn interruption_fixtures_follow_current_retry_contract() {
        let fixtures: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/turn_recovery.json"
        )))
        .unwrap();
        for fixture in fixtures.as_array().unwrap() {
            let mut attempts = 0;
            let error = fixture["error"].as_str().unwrap();
            let expected = fixture["expected_retries"].as_u64().unwrap() as u32;
            if expected == 0 {
                assert!(
                    provider_error_continuation_delay(error, "fixture", &mut attempts).is_none(),
                    "{}",
                    fixture["name"]
                );
                assert_eq!(attempts, 0, "{}", fixture["name"]);
            } else {
                for n in 1..=expected.max(1) {
                    let delay = provider_error_continuation_delay(error, "fixture", &mut attempts);
                    assert_eq!(delay, Some(3), "{} (attempt {n})", fixture["name"]);
                }
                assert_eq!(attempts, expected.max(1), "{}", fixture["name"]);
            }
        }
    }
}

#[cfg(test)]
mod provider_error_tests {
    use super::*;

    #[test]
    fn provider_recovery_stops_at_thirty_consecutive_failures() {
        let mut attempts = 0;
        for expected in 1..=30 {
            assert_eq!(
                provider_error_continuation_delay(
                    "connection reset by peer",
                    "AlphaCloud",
                    &mut attempts
                ),
                Some(3)
            );
            assert_eq!(attempts, expected);
        }
        assert_eq!(
            provider_error_continuation_delay(
                "connection reset by peer",
                "AlphaCloud",
                &mut attempts
            ),
            None
        );
        assert_eq!(attempts, 30);
    }

    #[test]
    fn exhausted_stream_budget_cannot_start_another_busy_retry_loop() {
        let error =
            "Provider request retry limit reached after 30 attempts: HTTP 503 service unavailable";
        assert!(!Agent::is_provider_busy_error(error));
        assert!(!Agent::is_transient_provider_error(error));
    }

    #[test]
    fn one_hour_cooldown_keeps_turn_recoverable_with_fixed_delay() {
        let error = "HTTP 429 rate limit exceeded\n\"retry_after_seconds\":3600";
        let mut attempts = 0;
        assert_eq!(
            provider_error_continuation_delay(error, "fixture", &mut attempts),
            Some(3)
        );
        assert_eq!(attempts, 1);
        assert!(Agent::is_stranded_tool_use_stop(Some("tool_calls")));
    }

    #[test]
    fn moderation_429_with_timeout_metadata_is_not_retried() {
        let error = "OpenAI-compatible chat request failed\n timeout: 180s\n status: 429 Too Many Requests\n response: data policy moderation";
        assert!(!Agent::is_transient_provider_error(error));
    }

    #[test]
    fn recognises_5xx_as_transient() {
        for s in [
            "OpenAI-compatible chat request failed\n  status: 500 internal server error",
            "status: 502 bad gateway",
            "status: 503 service unavailable",
            "status: 504 gateway timeout",
        ] {
            assert!(
                Agent::is_transient_provider_error(s),
                "{s} should be transient"
            );
        }
    }

    /// Regression: a GUI turn died after 64 tools / 101 minutes on a bare
    /// "Internal server error" — streamed error events carry only the
    /// reason phrase, no status digits, and neither in-turn predicate
    /// recognised it, so there was no retry and no failover.
    #[test]
    fn bare_5xx_prose_without_status_digits_is_transient_and_busy() {
        for s in [
            "Internal server error",
            "internal server error",
            "Bad Gateway",
            "Gateway Timeout",
            "Service Unavailable",
            "upstream error",
        ] {
            assert!(Agent::is_transient_provider_error(s), "{s}");
            assert!(Agent::is_provider_busy_error(s), "{s}");
            let mut attempts = 0;
            assert_eq!(
                provider_error_continuation_delay(s, "fixture", &mut attempts),
                Some(3),
                "{s} must auto-continue in-turn"
            );
        }
        // Final-error annotation must tell the user work is saved and
        // resumable, not leave a bare phrase.
        let annotated = annotate_final_turn_error(
            anyhow::anyhow!("Internal server error"),
            "Internal server error",
        );
        let text = format!("{annotated:#}");
        assert!(text.contains("completed tool results are saved"), "{text}");
        assert!(text.contains("resume"), "{text}");
        for status in [500, 502, 503, 504] {
            let explained = explain_hard_provider_error(&format!("status: {status} boom"))
                .expect("5xx explanation");
            assert!(explained.contains("saved"), "{explained}");
        }
    }

    #[test]
    fn recognises_rate_limit_429_as_transient() {
        assert!(Agent::is_transient_provider_error(
            "OpenAI-compatible chat request failed\n  status: 429 Too Many Requests\n  response: {\"error\":{\"message\":\"Provider returned error\",\"code\":429,\"metadata\":{\"raw\":\"minimax/minimax-m3:free is temporarily rate-limited upstream. Please retry shortly, or add your own key to accumulate your rate limits\"}}}"
        ));
    }

    #[test]
    fn does_not_retry_4xx() {
        for s in [
            "status: 400 bad request",
            "status: 401 unauthorized",
            "status: 402 payment required",
            "status: 403 forbidden",
            "status: 404 not found",
        ] {
            assert!(
                !Agent::is_transient_provider_error(s),
                "{s} should NOT be retried"
            );
        }
    }

    #[test]
    fn does_not_retry_429_without_rate_limit_words() {
        // OpenRouter returns 429 for data-policy violations and moderation
        // hits. Retrying those with the same prompt just hits the same wall.
        assert!(!Agent::is_transient_provider_error(
            "status: 429 moderation hit"
        ));
    }

    #[test]
    fn recognises_overloaded_and_retry_shortly() {
        assert!(Agent::is_transient_provider_error(
            "anthropic: model overloaded"
        ));
        assert!(Agent::is_transient_provider_error(
            "please try again shortly"
        ));
    }

    /// The live failure: a busy upstream ended the turn and the session sat
    /// idle until a human typed "ok" four times.
    #[test]
    fn busy_provider_errors_are_retried_in_turn() {
        for message in [
            "Provider is temporarily busy. Retry later or use /model to switch.",
            "AlphaCloud request failed (status: 429 Too Many Requests). The free route is temporarily busy.",
            "503 Service Unavailable",
            "502 Bad Gateway",
            "504 Gateway Timeout",
            "upstream overloaded",
            "model is currently overloaded",
            "rate limited, try again shortly",
        ] {
            assert!(
                Agent::is_provider_busy_error(message),
                "must retry in-turn: {message}"
            );
        }
    }

    /// A busy predicate that retries deterministic failures burns a turn's
    /// worth of API calls and hides the real error from the user.
    #[test]
    fn busy_provider_predicate_rejects_non_retryable_failures() {
        for message in [
            "401 Unauthorized: invalid api key",
            "400 Bad Request: unknown parameter",
            "Insufficient credit balance, please top up",
            "Provider guardrail stopped the response (stop_reason: refusal)",
            "content policy violation",
            "Provider request retry limit reached",
        ] {
            assert!(
                !Agent::is_provider_busy_error(message),
                "must not retry in-turn: {message}"
            );
        }
    }

    /// The AlphaCloud gateway's sanitized mid-stream error (see
    /// `alphacloud_stream_error`) is the exact message users hit when a free
    /// route dies mid-response. It must classify as transient so the
    /// auto-continue path commits the partial output and resumes instead of
    /// stalling the turn until the user types "continue" by hand.
    #[test]
    fn alphacloud_midstream_error_is_transient_for_auto_continue() {
        assert!(Agent::is_transient_provider_error(
            "AlphaCloud could not complete the streamed response. Try again shortly or switch model with /model."
        ));
        assert!(Agent::is_transient_provider_error(
            "AlphaCloud request failed (status: 429 Too Many Requests). The free route is temporarily busy."
        ));
    }

    #[test]
    fn does_not_match_status_codes_inside_model_versions() {
        // "gpt-5" contains "5" but must not register as a 5xx status.
        assert!(!Agent::is_transient_provider_error(
            "model gpt-5 does not exist"
        ));
    }

    #[test]
    fn real_local_context_overflow_400_is_not_retried() {
        // Regression: the verbatim error the user hit. Its own diagnostic
        // lines ("chat request failed", "timeout: 600s") used to match the
        // transport/needle heuristics, so a permanent 400 was treated as
        // transient and retried six times — injecting a duplicate
        // "[System reminder ...]" message on every attempt, growing the
        // prompt each time, and reporting "Network appears offline".
        let err = "OpenAI-compatible chat request failed\n  \
            endpoint: http://localhost:11434/v1/chat/completions\n  \
            model: huihui_ai/qwen3-coder-abliterated:latest\n  \
            auth: OPENAI_COMPAT_API_KEY\n  mode: streaming\n  \
            context_estimate: ~24936 tokens\n  timeout: 600s\n  \
            status: 400 Bad Request\n  response: \
            {\"error\":{\"message\":\"{\\\"error\\\":{\\\"code\\\":400,\\\"message\\\":\\\"request (34014 tokens) exceeds the available context size (4096 tokens), try increasing it\\\",\\\"type\\\":\\\"exceed_context_size_error\\\",\\\"n_prompt_tokens\\\":34014,\\\"n_ctx\\\":4096}}\",\"type\":\"invalid_request_error\",\"param\":null,\"code\":null}}";
        assert!(
            !Agent::is_transient_provider_error(err),
            "a 400 context overflow must not be retried"
        );
    }

    #[test]
    fn pre_flight_context_guard_failure_is_not_retried() {
        // The pre-flight guard fails before the request is sent, so an
        // identical retry can never succeed. Its message embeds
        // "timeout: 600s" too, which must not make it transient.
        let err = "OpenAI-compatible request exceeds context\n  \
            endpoint: http://127.0.0.1:8080/v1/chat/completions\n  \
            model: alpha\n  mode: streaming\n  context_estimate: \
            ~24936 prompt tokens + ~2048 reserved output = ~27000 \
            tokens\n  context_window: 16384 tokens\n  timeout: 600s\n  \
            Hint: compact the session (/compact)";
        assert!(!Agent::is_transient_provider_error(err));
    }

    #[test]
    fn genuine_local_transport_failures_are_still_retried() {
        // The 4xx guard must not swallow real local connectivity faults,
        // which have no status code and are worth another attempt.
        for s in [
            "OpenAI-compatible stream timeout\n  endpoint: http://localhost:11434/v1/chat/completions\n  timeout: no data received for 600 seconds",
            "OpenAI-compatible stream error\n  endpoint: http://localhost:11434/v1/chat/completions\n  error: connection reset by peer",
            "connection refused talking to http://localhost:11434/v1/chat/completions",
        ] {
            assert!(
                Agent::is_transient_provider_error(s),
                "{s} should be retried"
            );
        }
    }

    #[test]
    fn extract_retry_after_from_openrouter_response() {
        let error = r#"status: 429 Too Many Requests
  response: {"error":{"metadata":{"retry_after_seconds":60,"retry_after_seconds_raw":60}}}"#;
        assert_eq!(extract_retry_after_secs(error), Some(60));
    }

    #[test]
    fn extract_retry_after_prefers_raw_field() {
        let error = r#"retry_after_seconds_raw":30,"retry_after_seconds":60"#;
        assert_eq!(extract_retry_after_secs(error), Some(30));
    }

    #[test]
    fn extract_retry_after_none_when_missing() {
        assert_eq!(extract_retry_after_secs("no retry info here"), None);
    }

    #[test]
    fn retry_delay_uses_provider_hint() {
        let error = r#"retry_after_seconds":45"#;
        assert_eq!(retry_delay_for_error(error, 1), 45);
    }

    #[test]
    fn retry_delay_does_not_shorten_explicit_cooldown() {
        let error = r#"retry_after_seconds":300"#;
        assert_eq!(retry_delay_for_error(error, 1), 300);
        assert_eq!(
            extract_retry_after_secs(r#"retry_after_seconds":3541"#),
            Some(3541)
        );
    }

    #[test]
    fn retry_delay_uses_backoff_when_no_hint() {
        let d1 = retry_delay_for_error("no hint", 1);
        let d2 = retry_delay_for_error("no hint", 2);
        let d3 = retry_delay_for_error("no hint", 3);
        assert!(d1 >= 5, "minimum delay should be >= 5s, got {d1}");
        assert!(d1 < d2, "backoff should increase: {d1} < {d2}");
        assert!(d2 < d3, "backoff should increase: {d2} < {d3}");
    }

    #[test]
    fn contains_429_with_rate_limit_matches_common_patterns() {
        assert!(contains_429_with_rate_limit(
            "status: 429 too many requests"
        ));
        assert!(contains_429_with_rate_limit(
            "status: 429 rate limit exceeded"
        ));
        assert!(contains_429_with_rate_limit(
            "status: 429 temporarily rate-limited"
        ));
        assert!(contains_429_with_rate_limit("status: 429 throttled"));
        assert!(contains_429_with_rate_limit("status: 429 quota exceeded"));
        assert!(!contains_429_with_rate_limit("status: 429 moderation hit"));
    }

    /// A gateway that rejects the *client* (not the request) must not be
    /// reported as a generic "key missing" hint: the actionable difference is
    /// that no model on that endpoint will work and only a new key will.
    #[test]
    fn unauthorized_client_errors_get_a_client_rejected_hint() {
        // The exact shape the OpenAI-compatible runtime produces.
        let error = "HTTP 401 (unauthorized): the API key was rejected\n\nUpstream says: OpenAI-compatible chat request failed\n  endpoint: https://agentrouter.org/v1/chat/completions\n  model: glm-5.2\n  status: 401 Unauthorized\n  response: {\"error\":{\"message\":\"unauthorized client detected, contact support\"},\"message\":\"UNAUTHENTICATED\",\"success\":false,\"type\":\"unauthorized_client_error\"}";
        let explanation = explain_hard_provider_error(error)
            .expect("a 401 with a status must produce an explanation");
        assert!(
            explanation.contains("unauthorized client"),
            "the hint must name the actual failure: {explanation}"
        );
        assert!(
            explanation.contains("not a model problem"),
            "the hint must say that switching models cannot help: {explanation}"
        );
        assert!(
            explanation.contains("agentrouter.org/console/token"),
            "the hint must point at the key issuer: {explanation}"
        );
    }

    /// A plain 401 keeps the generic wording.
    #[test]
    fn plain_unauthorized_errors_keep_the_generic_hint() {
        let error = "OpenAI-compatible chat request failed\n  endpoint: https://api.example.com/v1/chat/completions\n  status: 401 Unauthorized\n  response: {\"error\":{\"message\":\"invalid api key\"}}";
        let explanation = explain_hard_provider_error(error)
            .expect("a 401 with a status must produce an explanation");
        assert!(
            explanation.contains("Run `/login` or `/keys`"),
            "the generic hint must stay actionable: {explanation}"
        );
        assert!(
            !explanation.contains("not a model problem"),
            "the generic hint must not claim model-independence: {explanation}"
        );
    }

    #[test]
    fn empty_user_reply_retries_once_only_for_a_clean_stop() {
        let mut retried = false;
        for reason in [
            "refusal",
            "safety",
            "policy_violation",
            "cancelled",
            "length",
            "tool_use",
            "unknown",
        ] {
            assert!(!Agent::retry_empty_user_reply(
                true,
                false,
                Some(reason),
                &mut retried
            ));
        }
        assert!(!Agent::retry_empty_user_reply(
            false,
            false,
            None,
            &mut retried
        ));
        assert!(!Agent::retry_empty_user_reply(
            true,
            true,
            None,
            &mut retried
        ));
        assert!(Agent::retry_empty_user_reply(
            true,
            false,
            Some("END_TURN"),
            &mut retried
        ));
        assert!(!Agent::retry_empty_user_reply(
            true,
            false,
            Some("stop"),
            &mut retried
        ));
    }

    #[test]
    fn unfinished_task_state_recovers_monitoring_in_every_language() {
        for text in [
            "سأواصل مراقبة المهمة حتى تنتهي.",
            "我会继续监控任务，直到完成。",
            "Seguiré supervisando la tarea hasta que termine.",
            "I'll continue monitoring until the task finishes.",
            "الخطوة التالية\n\n١. سأراجع النتيجة\n٢. سأكمل العمل",
        ] {
            assert!(
                Agent::visible_text_announces_missing_tool_call(text, true),
                "{text}"
            );
            assert!(Agent::work_remaining_notice(text, true).is_some(), "{text}");
        }
    }

    #[test]
    fn completed_task_state_does_not_poke_genuine_final_answers() {
        for text in [
            "اكتملت المهمة والنتيجة موثقة.",
            "任务已完成，结果已记录。",
            "La tarea terminó y el resultado está documentado.",
            "Complete.\n\n## Results\nAll checks pass.",
            "Example:",
            "A value can end with an ellipsis…",
            "The old message was:\n> I'll keep monitoring.",
            "```text\n- [ ] example only\n```",
        ] {
            assert!(
                !Agent::visible_text_announces_missing_tool_call(text, false),
                "{text}"
            );
            assert!(
                Agent::work_remaining_notice(text, false).is_none(),
                "{text}"
            );
        }
        for offer in ["هل أتابع؟", "是否继续？", "Should I continue?"] {
            assert!(Agent::visible_text_announces_missing_tool_call(offer, true));
            assert!(!Agent::visible_text_announces_missing_tool_call(
                offer, false
            ));
        }
        // Structural rule (todo::turn_needs_continuation): while actionable
        // work remains, no trailing question ends the turn, whatever its
        // shape — the model records a blocked todo and continues the
        // remaining independent work. With no work remaining, questions
        // stop normally.
        for question in ["Which branch?", "Continue with deployment?", "Continue?"] {
            assert!(Agent::visible_text_announces_missing_tool_call(
                question, true
            ));
            assert!(!Agent::visible_text_announces_missing_tool_call(
                question, false
            ));
        }
    }

    #[test]
    fn explicit_unfinished_checklist_recovers_without_a_saved_plan() {
        for text in [
            "- [ ] تشغيل الاختبار",
            "- [ ] 运行测试",
            "- [ ] Ejecutar la prueba",
        ] {
            assert!(Agent::visible_text_defers_remaining_work(text));
            assert!(Agent::visible_text_announces_missing_tool_call(text, false));
        }
        assert!(!Agent::visible_text_defers_remaining_work("- [x] Complete"));
    }
}
