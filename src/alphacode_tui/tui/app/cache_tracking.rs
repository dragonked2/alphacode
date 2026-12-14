//! Cache tracking.
use super::*;

impl App {
    pub(in crate::alphacode_tui::tui) fn provider_busy_backoff(
        attempt: u32,
        retry_after_secs: Option<u64>,
    ) -> Option<Duration> {
        use crate::alphacode_provider_core::retry::{RetryReason, backoff_for};
        use crate::alphacode_provider_core::retry_after::MAX_AUTOMATIC_WAIT;

        let hint = retry_after_secs
            .filter(|secs| *secs > 0)
            .map(Duration::from_secs);
        if hint.is_some_and(|delay| delay > MAX_AUTOMATIC_WAIT) {
            return None;
        }
        Some(backoff_for(RetryReason::RateLimited, attempt, hint))
    }
}

impl App {
    pub(in crate::alphacode_tui::tui) fn begin_kv_cache_request(
        &mut self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
    ) {
        let turn_number = self
            .display_messages
            .iter()
            .filter(|message| message.role == "user")
            .count()
            .max(1);
        if self.kv_cache.kv_cache_turn_number == Some(turn_number) {
            self.kv_cache.kv_cache_turn_call_index = self
                .kv_cache
                .kv_cache_turn_call_index
                .saturating_add(1)
                .max(1);
        } else {
            self.kv_cache.kv_cache_turn_number = Some(turn_number);
            self.kv_cache.kv_cache_turn_call_index = 1;
        }

        let baseline = self.kv_cache_baseline_for_current_session();
        let signature =
            Self::kv_cache_request_signature(messages, tools, system_static, system_dynamic);
        let baseline_messages_prefix_matches = baseline
            .as_ref()
            .and_then(|baseline| baseline.signature.as_ref())
            .map(|previous| Self::kv_cache_signatures_prefix_match(&signature, previous));

        self.maybe_push_cold_cache_warning(
            turn_number,
            self.kv_cache.kv_cache_turn_call_index,
            baseline.as_ref(),
        );
        self.pause_streaming_tps(false);
        self.kv_cache.current_api_usage_recorded = false;
        self.mark_stream_usage_call_boundary();

        self.kv_cache.pending_kv_cache_request = Some(PendingKvCacheRequest {
            turn_number,
            call_index: self.kv_cache.kv_cache_turn_call_index,
            provider: self.kv_cache_provider_name(),
            model: self.kv_cache_provider_model(),
            upstream_provider: self.upstream_provider.clone(),
            signature: Some(signature),
            baseline_messages_prefix_matches,
            baseline,
            cache_generation: self.kv_cache.cache_generation,
        });
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn begin_remote_kv_cache_request(
        &mut self,
        signature: KvCacheRequestSignature,
    ) {
        let turn_number = self
            .display_messages
            .iter()
            .filter(|message| message.role == "user")
            .count()
            .max(1);
        if self.kv_cache.kv_cache_turn_number == Some(turn_number) {
            self.kv_cache.kv_cache_turn_call_index = self
                .kv_cache
                .kv_cache_turn_call_index
                .saturating_add(1)
                .max(1);
        } else {
            self.kv_cache.kv_cache_turn_number = Some(turn_number);
            self.kv_cache.kv_cache_turn_call_index = 1;
        }

        let baseline = self.kv_cache_baseline_for_current_session();
        let baseline_messages_prefix_matches = baseline
            .as_ref()
            .and_then(|baseline| baseline.signature.as_ref())
            .map(|previous| Self::kv_cache_signatures_prefix_match(&signature, previous));
        self.maybe_push_cold_cache_warning(
            turn_number,
            self.kv_cache.kv_cache_turn_call_index,
            baseline.as_ref(),
        );
        self.pause_streaming_tps(false);
        self.kv_cache.current_api_usage_recorded = false;
        self.mark_stream_usage_call_boundary();
        self.kv_cache.pending_kv_cache_request = Some(PendingKvCacheRequest {
            turn_number,
            call_index: self.kv_cache.kv_cache_turn_call_index,
            provider: self.kv_cache_provider_name(),
            model: self.kv_cache_provider_model(),
            upstream_provider: self.upstream_provider.clone(),
            signature: Some(signature),
            baseline_messages_prefix_matches,
            baseline,
            cache_generation: self.kv_cache.cache_generation,
        });
    }
}

impl App {
    /// Session id the next KV-cache baseline should be tagged with.
    ///
    /// A single `App` can stream several sessions over its lifetime (remote
    /// session switches, local handoffs). The baseline must only be compared
    /// against requests from the same session, so we capture the active id here.
    pub(super) fn kv_cache_session_id(&self) -> Option<String> {
        if self.is_remote {
            self.remote_session_id.clone()
        } else {
            Some(self.session.id.clone())
        }
    }
}

impl App {
    /// Return the stored baseline only when it belongs to the active session.
    ///
    /// Diffing a request against a baseline captured for a different (often
    /// larger) session makes the new history look like a broken prefix and
    /// emits a spurious `harness:_prefix_changed` miss. Treat a foreign baseline
    /// as absent (warmup) instead.
    pub(super) fn kv_cache_baseline_for_current_session(&self) -> Option<KvCacheBaseline> {
        let baseline = self.kv_cache.kv_cache_baseline.clone()?;
        let current = self.kv_cache_session_id();
        if baseline.session_id == current
            && baseline.cache_generation == self.kv_cache.cache_generation
        {
            Some(baseline)
        } else {
            None
        }
    }
}

impl App {
    pub(super) fn maybe_push_cold_cache_warning(
        &mut self,
        turn_number: usize,
        call_index: u16,
        baseline: Option<&KvCacheBaseline>,
    ) {
        if turn_number <= 1 || call_index != 1 {
            return;
        }
        let Some(baseline) = baseline else {
            return;
        };
        self.push_cold_cache_warning_for_baseline(baseline, ColdCacheWarningTrigger::RequestStart);
    }
}

impl App {
    /// Idle-tick counterpart of [`Self::maybe_push_cold_cache_warning`]: warn
    /// in the transcript the moment the prompt-cache TTL expires while the
    /// session sits idle, instead of only after the user submits the next
    /// message and the miss is already unavoidable. Returns true when a
    /// warning was pushed so the tick loop can request a redraw.
    pub(in crate::alphacode_tui::tui) fn maybe_push_idle_cold_cache_warning(&mut self) -> bool {
        if self.is_processing {
            return false;
        }
        // Cheap per-tick gates first: this runs on every tick (up to animation
        // cadence), and the baseline clone below can carry a full request
        // signature, so bail before cloning whenever possible.
        {
            let Some(baseline) = self.kv_cache.kv_cache_baseline.as_ref() else {
                return false;
            };
            if self.kv_cache.cold_cache_warned_baseline_completed_at == Some(baseline.completed_at)
            {
                return false;
            }
            let Some(ttl_secs) = crate::alphacode_tui::tui::cache_ttl_for_provider_model(
                &baseline.provider,
                Some(&baseline.model),
            ) else {
                return false;
            };
            if baseline.completed_at.elapsed().as_secs() < ttl_secs {
                return false;
            }
        }
        // Turn-1 sessions have no meaningful warm prefix to lose; mirror the
        // request-start gate.
        let user_turns = self
            .display_messages
            .iter()
            .filter(|message| message.role == "user")
            .count();
        if user_turns < 1 {
            return false;
        }
        let Some(baseline) = self.kv_cache_baseline_for_current_session() else {
            return false;
        };
        self.push_cold_cache_warning_for_baseline(&baseline, ColdCacheWarningTrigger::IdleExpiry)
    }
}

impl App {
    /// Push the cold-cache transcript warning if `baseline`'s TTL has expired
    /// and this cold period has not been warned about yet. Returns true when
    /// a warning was pushed.
    pub(super) fn push_cold_cache_warning_for_baseline(
        &mut self,
        baseline: &KvCacheBaseline,
        trigger: ColdCacheWarningTrigger,
    ) -> bool {
        let Some(ttl_secs) = crate::alphacode_tui::tui::cache_ttl_for_provider_model(
            &baseline.provider,
            Some(&baseline.model),
        ) else {
            return false;
        };
        let age_secs = baseline.completed_at.elapsed().as_secs();
        if age_secs < ttl_secs {
            return false;
        }
        // Warn at most once per cache write (the baseline's completed_at is
        // refreshed by every completed call, which re-arms the warning).
        if self.kv_cache.cold_cache_warned_baseline_completed_at == Some(baseline.completed_at) {
            return false;
        }
        self.kv_cache.cold_cache_warned_baseline_completed_at = Some(baseline.completed_at);

        let expired_ago_secs = age_secs.saturating_sub(ttl_secs);
        let tokens = baseline.input_tokens;
        let token_label = if tokens >= 1_000_000 {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        } else if tokens >= 1_000 {
            format!("{}K", tokens / 1_000)
        } else {
            tokens.to_string()
        };
        // Keep this to a single short line. The idle trigger fires the moment
        // the TTL expires, so an "N ago" detail would always read ~0s there;
        // the request-start fallback can fire long after expiry (e.g.
        // suspended TUI), where the age is genuinely informative.
        let message = match trigger {
            ColdCacheWarningTrigger::IdleExpiry => format!(
                "🧊 Prompt cache went cold · next turn may resend ~{} tok · /cache extends",
                token_label
            ),
            ColdCacheWarningTrigger::RequestStart => format!(
                "🧊 Prompt cache went cold {} ago · this request may resend ~{} tok",
                crate::alphacode_tui::tui::format_compact_age(expired_ago_secs),
                token_label
            ),
        };
        self.push_display_message(DisplayMessage::system(message));
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui) fn record_completed_stream_cache_usage(&mut self) -> bool {
        let has_cache_telemetry = self.streaming.streaming_cache_read_tokens.is_some()
            || self.streaming.streaming_cache_creation_tokens.is_some();
        if self.kv_cache.current_api_usage_recorded {
            return false;
        }
        if self.streaming.streaming_input_tokens == 0 {
            return false;
        }

        let optimal_input_tokens = self.token_accounting.cache_next_optimal_input_tokens;
        // Stash the *effective* prompt size for this request so the next request's
        // cache-read can be compared against everything that just became cacheable.
        // For split-accounting providers (Anthropic) bare `input` is only the
        // uncached remainder, so the reusable prefix is input + read + creation.
        let effective_prompt_tokens =
            crate::alphacode_tui::tui::info_widget::effective_prompt_tokens(
                self.streaming.streaming_input_tokens,
                self.streaming.streaming_cache_read_tokens.unwrap_or(0),
                self.streaming.streaming_cache_creation_tokens.unwrap_or(0),
            );
        self.token_accounting.cache_next_optimal_input_tokens = Some(effective_prompt_tokens);

        let request = self
            .kv_cache
            .pending_kv_cache_request
            .take()
            .unwrap_or_else(|| self.fallback_pending_kv_cache_request());
        self.kv_cache.current_api_usage_recorded = true;

        self.record_kv_cache_miss_sample(&request);

        let baseline_session_id = self.kv_cache_session_id();

        if !has_cache_telemetry {
            self.kv_cache.kv_cache_baseline = Some(KvCacheBaseline {
                session_id: baseline_session_id,
                cache_generation: request.cache_generation,
                input_tokens: self.streaming.streaming_input_tokens,
                completed_at: Instant::now(),
                provider: request.provider,
                model: request.model,
                upstream_provider: request.upstream_provider,
                signature: request.signature,
            });
            return true;
        }

        self.token_accounting.total_cache_reported_input_tokens = self
            .token_accounting
            .total_cache_reported_input_tokens
            .saturating_add(self.streaming.streaming_input_tokens);
        if let Some(optimal) = optimal_input_tokens {
            self.token_accounting.total_cache_optimal_input_tokens = self
                .token_accounting
                .total_cache_optimal_input_tokens
                .saturating_add(optimal);
        }
        self.token_accounting.total_cache_read_tokens = self
            .token_accounting
            .total_cache_read_tokens
            .saturating_add(self.streaming.streaming_cache_read_tokens.unwrap_or(0));
        self.token_accounting.total_cache_creation_tokens = self
            .token_accounting
            .total_cache_creation_tokens
            .saturating_add(self.streaming.streaming_cache_creation_tokens.unwrap_or(0));
        self.token_accounting.last_cache_reported_input_tokens =
            Some(self.streaming.streaming_input_tokens);
        self.token_accounting.last_cache_read_tokens =
            Some(self.streaming.streaming_cache_read_tokens.unwrap_or(0));
        self.token_accounting.last_cache_creation_tokens =
            Some(self.streaming.streaming_cache_creation_tokens.unwrap_or(0));
        self.token_accounting.last_cache_optimal_input_tokens = optimal_input_tokens;

        self.log_kv_cache_usage_summary(&request, optimal_input_tokens);

        self.kv_cache.kv_cache_baseline = Some(KvCacheBaseline {
            session_id: baseline_session_id,
            cache_generation: request.cache_generation,
            input_tokens: effective_prompt_tokens,
            completed_at: Instant::now(),
            provider: request.provider,
            model: request.model,
            upstream_provider: request.upstream_provider,
            signature: request.signature,
        });
        true
    }
}

impl App {
    pub(super) fn log_kv_cache_usage_summary(
        &self,
        request: &PendingKvCacheRequest,
        optimal_input_tokens: Option<u64>,
    ) {
        let input_tokens = self.streaming.streaming_input_tokens;
        let read_tokens = self.streaming.streaming_cache_read_tokens.unwrap_or(0);
        let creation_tokens = self.streaming.streaming_cache_creation_tokens.unwrap_or(0);
        let read_pct = ratio_pct(read_tokens, input_tokens);
        let creation_pct = ratio_pct(creation_tokens, input_tokens);
        let optimal_read_pct = optimal_input_tokens.map(|optimal| ratio_pct(read_tokens, optimal));
        let session_read_pct = ratio_pct(
            self.token_accounting.total_cache_read_tokens,
            self.token_accounting.total_cache_reported_input_tokens,
        );
        let session_optimal_read_pct = if self.token_accounting.total_cache_optimal_input_tokens > 0
        {
            Some(ratio_pct(
                self.token_accounting.total_cache_read_tokens,
                self.token_accounting.total_cache_optimal_input_tokens,
            ))
        } else {
            None
        };
        let miss = self
            .kv_cache
            .kv_cache_miss_samples
            .last()
            .filter(|sample| {
                sample.turn_number == request.turn_number && sample.call_index == request.call_index
            })
            .map(|sample| {
                format!(
                    "{}:{}",
                    sample.missed_tokens,
                    sample.reason.label().replace(' ', "_")
                )
            })
            .unwrap_or_else(|| {
                if request.baseline.is_none() {
                    "warmup:no_baseline".to_string()
                } else {
                    "none".to_string()
                }
            });
        let baseline_age_secs = request
            .baseline
            .as_ref()
            .map(|baseline| baseline.completed_at.elapsed().as_secs());
        let baseline_input_tokens = request
            .baseline
            .as_ref()
            .map(|baseline| baseline.input_tokens);
        let missed_tokens =
            baseline_input_tokens.map(|baseline| baseline.saturating_sub(read_tokens));
        let ttl_secs = request.baseline.as_ref().and_then(|baseline| {
            crate::alphacode_tui::tui::cache_ttl_for_provider_model(
                &baseline.provider,
                Some(&baseline.model),
            )
        });
        let ttl_remaining_secs = ttl_secs
            .zip(baseline_age_secs)
            .map(|(ttl, age)| ttl.saturating_sub(age));
        let current_signature = request.signature.as_ref();
        let baseline_signature = request
            .baseline
            .as_ref()
            .and_then(|baseline| baseline.signature.as_ref());
        let system_static_hash_changed = current_signature
            .zip(baseline_signature)
            .map(|(current, baseline)| current.system_static_hash != baseline.system_static_hash);
        let tools_hash_changed = current_signature
            .zip(baseline_signature)
            .map(|(current, baseline)| current.tools_hash != baseline.tools_hash);
        let message_full_hash_changed = current_signature
            .zip(baseline_signature)
            .map(|(current, baseline)| current.messages_hash != baseline.messages_hash);
        let message_prefix_changed = request
            .baseline_messages_prefix_matches
            .map(|matches| !matches);
        let common_prefix_messages = current_signature
            .zip(baseline_signature)
            .map(|(current, baseline)| Self::kv_cache_common_prefix_messages(current, baseline));
        let first_changed_message_index = common_prefix_messages
            .zip(baseline_signature.map(|signature| signature.message_count))
            .and_then(|(common, baseline_count)| (common < baseline_count).then_some(common));
        let dynamic_hash_changed = current_signature
            .zip(baseline_signature)
            .map(|(current, baseline)| current.ephemeral_hash != baseline.ephemeral_hash);
        let current_message_count = current_signature.map(|signature| signature.message_count);
        let baseline_message_count = baseline_signature.map(|signature| signature.message_count);
        let current_tool_count = current_signature.map(|signature| signature.tool_count);
        let baseline_tool_count = baseline_signature.map(|signature| signature.tool_count);
        let current_system_chars = current_signature.map(|signature| signature.system_static_chars);
        let baseline_system_chars =
            baseline_signature.map(|signature| signature.system_static_chars);
        let current_tools_json_chars =
            current_signature.map(|signature| signature.tools_json_chars);
        let baseline_tools_json_chars =
            baseline_signature.map(|signature| signature.tools_json_chars);
        let current_messages_json_chars =
            current_signature.map(|signature| signature.messages_json_chars);
        let baseline_messages_json_chars =
            baseline_signature.map(|signature| signature.messages_json_chars);
        let current_ephemeral_chars = current_signature.map(|signature| signature.ephemeral_chars);
        let baseline_ephemeral_chars =
            baseline_signature.map(|signature| signature.ephemeral_chars);
        let current_ephemeral_message_count =
            current_signature.map(|signature| signature.ephemeral_message_count);
        let baseline_ephemeral_message_count =
            baseline_signature.map(|signature| signature.ephemeral_message_count);
        let current_hashes_present = current_signature
            .map(|signature| !signature.message_hashes.is_empty())
            .unwrap_or(false);
        let baseline_hashes_present = baseline_signature
            .map(|signature| !signature.message_hashes.is_empty())
            .unwrap_or(false);

        crate::logging::info(&format!(
            "KV_CACHE_USAGE: turn={} call={} provider={} upstream={:?} model={} \
             input={} cache_read={} cache_write={} read_pct={} write_pct={} \
             optimal_input={:?} optimal_read_pct={:?} missed_tokens={:?} miss={} \
             session_input={} session_read={} session_write={} session_read_pct={} \
             session_optimal_input={} session_optimal_read_pct={:?} \
             baseline_input={:?} baseline_age_secs={:?} ttl_secs={:?} ttl_remaining_secs={:?} \
             prefix_matches={:?} common_prefix_messages={:?} first_changed_message_index={:?} \
             system_changed={:?} tools_changed={:?} message_prefix_changed={:?} message_full_hash_changed={:?} dynamic_changed={:?} \
             message_count={:?} baseline_message_count={:?} tool_count={:?} baseline_tool_count={:?} \
             system_chars={:?} baseline_system_chars={:?} tools_json_chars={:?} baseline_tools_json_chars={:?} \
             messages_json_chars={:?} baseline_messages_json_chars={:?} ephemeral_chars={:?} baseline_ephemeral_chars={:?} \
             ephemeral_message_count={:?} baseline_ephemeral_message_count={:?} message_hashes_present={} baseline_message_hashes_present={} \
             connection={:?} status_detail={:?}",
            request.turn_number,
            request.call_index,
            request.provider,
            request.upstream_provider,
            request.model,
            input_tokens,
            read_tokens,
            creation_tokens,
            read_pct,
            creation_pct,
            optimal_input_tokens,
            optimal_read_pct,
            missed_tokens,
            miss,
            self.token_accounting.total_cache_reported_input_tokens,
            self.token_accounting.total_cache_read_tokens,
            self.token_accounting.total_cache_creation_tokens,
            session_read_pct,
            self.token_accounting.total_cache_optimal_input_tokens,
            session_optimal_read_pct,
            baseline_input_tokens,
            baseline_age_secs,
            ttl_secs,
            ttl_remaining_secs,
            request.baseline_messages_prefix_matches,
            common_prefix_messages,
            first_changed_message_index,
            system_static_hash_changed,
            tools_hash_changed,
            message_prefix_changed,
            message_full_hash_changed,
            dynamic_hash_changed,
            current_message_count,
            baseline_message_count,
            current_tool_count,
            baseline_tool_count,
            current_system_chars,
            baseline_system_chars,
            current_tools_json_chars,
            baseline_tools_json_chars,
            current_messages_json_chars,
            baseline_messages_json_chars,
            current_ephemeral_chars,
            baseline_ephemeral_chars,
            current_ephemeral_message_count,
            baseline_ephemeral_message_count,
            current_hashes_present,
            baseline_hashes_present,
            self.connection_type.as_deref(),
            self.status_detail.as_deref(),
        ));
    }
}

impl App {
    pub(super) fn fallback_pending_kv_cache_request(&self) -> PendingKvCacheRequest {
        PendingKvCacheRequest {
            turn_number: self
                .display_messages
                .iter()
                .filter(|message| message.role == "user")
                .count()
                .max(1),
            call_index: 1,
            provider: self.kv_cache_provider_name(),
            model: self.kv_cache_provider_model(),
            upstream_provider: self.upstream_provider.clone(),
            signature: None,
            baseline_messages_prefix_matches: None,
            baseline: self.kv_cache_baseline_for_current_session(),
            cache_generation: self.kv_cache.cache_generation,
        }
    }
}

impl App {
    pub(super) fn record_kv_cache_miss_sample(&mut self, request: &PendingKvCacheRequest) {
        let Some(baseline) = request.baseline.as_ref() else {
            return;
        };
        let expected_tokens = baseline.input_tokens;
        if expected_tokens == 0 {
            return;
        }

        let read_tokens = self.streaming.streaming_cache_read_tokens.unwrap_or(0);
        let missed_tokens = expected_tokens.saturating_sub(read_tokens);
        if missed_tokens < Self::KV_CACHE_MIN_MISSED_TOKENS {
            return;
        }

        let optimal_pct = ratio_pct(read_tokens, expected_tokens);
        let reason =
            self.classify_kv_cache_miss_reason(request, baseline, read_tokens, optimal_pct);
        if optimal_pct >= Self::KV_CACHE_OPTIMAL_OK_PCT
            && !matches!(
                reason,
                KvCacheMissReason::ProviderSwitch
                    | KvCacheMissReason::ModelSwitch
                    | KvCacheMissReason::UpstreamSwitch
                    | KvCacheMissReason::Expired
                    | KvCacheMissReason::HarnessSystemChanged
                    | KvCacheMissReason::HarnessToolsChanged
                    | KvCacheMissReason::HarnessPrefixChanged
            )
        {
            return;
        }

        self.kv_cache.kv_cache_miss_samples.push(KvCacheMissSample {
            turn_number: request.turn_number,
            call_index: request.call_index,
            missed_tokens,
            reason,
        });
        if self.kv_cache.kv_cache_miss_samples.len() > Self::KV_CACHE_MAX_MISS_SAMPLES {
            let overflow =
                self.kv_cache.kv_cache_miss_samples.len() - Self::KV_CACHE_MAX_MISS_SAMPLES;
            self.kv_cache.kv_cache_miss_samples.drain(0..overflow);
        }

        self.maybe_push_kv_cache_miss_notice(
            request.turn_number,
            reason,
            missed_tokens,
            baseline.completed_at,
        );
    }
}

impl App {
    /// Surface a loud in-chat alarm when a request missed the KV cache for a
    /// harness-caused (avoidable) reason. Provider/model/upstream switches and
    /// TTL expiry are legitimate and intentionally excluded — those are user- or
    /// time-driven, not harness bugs. The harness should essentially never
    /// invalidate the prefix cache on its own, so when it does we want it to be
    /// visible immediately rather than buried in logs.
    ///
    /// Some harness actions do legitimately change the prompt mid-session
    /// (config reloads, skill reloads). Those sites document the invalidation
    /// in `cache_invalidation` when it happens; if a documented cause is found
    /// between the baseline and this request, the notice attributes the miss
    /// to it (informational) instead of raising the unexplained-bust alarm.
    pub(super) fn maybe_push_kv_cache_miss_notice(
        &mut self,
        turn_number: usize,
        reason: KvCacheMissReason,
        missed_tokens: u64,
        baseline_completed_at: Instant,
    ) {
        if !crate::config::config().features.kv_cache_miss_notices {
            return;
        }
        let detail = match reason {
            KvCacheMissReason::HarnessSystemChanged => "system prompt changed mid-session",
            KvCacheMissReason::HarnessToolsChanged => "tool set changed mid-session",
            KvCacheMissReason::HarnessPrefixChanged => "an earlier message was modified",
            // Not harness-caused: provider/model/upstream switch, TTL expiry,
            // and the soft zero/low-read diagnostics. Skip the alarm for these.
            _ => return,
        };

        let token_label = if missed_tokens >= 1_000_000 {
            format!("{:.1}M", missed_tokens as f64 / 1_000_000.0)
        } else if missed_tokens >= 1_000 {
            format!("{}K", missed_tokens / 1_000)
        } else {
            missed_tokens.to_string()
        };

        // Documented invalidation between the baseline and now: expected
        // resend, attribute instead of alarm.
        if let Some(cause) = crate::cache_invalidation::most_recent_since(baseline_completed_at) {
            crate::logging::info(&format!(
                "KV cache refresh [{}] turn {}: ~{} tokens resent ({})",
                cause.source, turn_number, token_label, detail,
            ));
            return;
        }

        crate::logging::info(&format!(
            "KV cache miss [{}] turn {}: ~{} tokens resent ({})",
            reason.label(),
            turn_number,
            token_label,
            detail,
        ));
    }
}

impl App {
    pub(super) fn classify_kv_cache_miss_reason(
        &self,
        request: &PendingKvCacheRequest,
        baseline: &KvCacheBaseline,
        read_tokens: u64,
        optimal_pct: u8,
    ) -> KvCacheMissReason {
        if baseline.provider != request.provider {
            return KvCacheMissReason::ProviderSwitch;
        }
        if baseline.model != request.model {
            return KvCacheMissReason::ModelSwitch;
        }
        if baseline.upstream_provider.is_some()
            && request.upstream_provider.is_some()
            && baseline.upstream_provider != request.upstream_provider
        {
            return KvCacheMissReason::UpstreamSwitch;
        }

        if let Some(ttl_secs) = crate::alphacode_tui::tui::cache_ttl_for_provider_model(
            &baseline.provider,
            Some(&baseline.model),
        ) && baseline.completed_at.elapsed() >= Duration::from_secs(ttl_secs)
        {
            return KvCacheMissReason::Expired;
        }

        if let (Some(previous), Some(current)) = (&baseline.signature, &request.signature) {
            if previous.system_static_hash != current.system_static_hash {
                return KvCacheMissReason::HarnessSystemChanged;
            }
            if previous.tools_hash != current.tools_hash
                || previous.tool_count != current.tool_count
            {
                return KvCacheMissReason::HarnessToolsChanged;
            }
        }

        if request.baseline_messages_prefix_matches == Some(false) {
            return KvCacheMissReason::HarnessPrefixChanged;
        }

        if self.streaming.streaming_cache_read_tokens.is_none() {
            return KvCacheMissReason::Unknown;
        }
        if read_tokens == 0 {
            return KvCacheMissReason::ZeroRead;
        }
        if optimal_pct < Self::KV_CACHE_OPTIMAL_OK_PCT {
            return KvCacheMissReason::LowRead;
        }
        KvCacheMissReason::Unknown
    }
}

impl App {
    pub(super) fn kv_cache_provider_name(&self) -> String {
        if self.uses_server_or_replay_metadata() {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| self.provider.name().to_string())
        } else {
            self.provider.name().to_string()
        }
    }
}

impl App {
    pub(super) fn kv_cache_provider_model(&self) -> String {
        if self.uses_server_or_replay_metadata() {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| self.provider.model())
        } else {
            self.provider.model()
        }
    }
}

impl App {
    pub(super) fn kv_cache_request_signature(
        messages: &[Message],
        tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
    ) -> KvCacheRequestSignature {
        let dynamic_trimmed = system_dynamic.trim();
        // One projection and one encoding per message. The signature needs the
        // per-message hashes, the whole-transcript hash and the transcript
        // length, and the earlier version recomputed the projection twice and
        // the encoding three times over the entire conversation on every API
        // call. Building the encoded array once yields byte-identical values
        // for all three.
        let mut encoded_messages = String::new();
        encoded_messages.push('[');
        let mut message_hashes = Vec::with_capacity(messages.len());
        for (index, message) in messages.iter().enumerate() {
            if index > 0 {
                encoded_messages.push(',');
            }
            let encoded =
                serde_json::to_string(&cache_relevant_message_value(message)).unwrap_or_default();
            message_hashes.push(stable_hash_str(&encoded));
            encoded_messages.push_str(&encoded);
        }
        encoded_messages.push(']');
        // The logged size is the raw transcript, timestamps included, so keep
        // counting those bytes — but stream them through a counter instead of
        // materializing a second full copy.
        let mut raw_counter = ByteCounter(0);
        let _ = serde_json::to_writer(&mut raw_counter, messages);
        let tools_encoded = serde_json::to_string(tools).unwrap_or_default();
        KvCacheRequestSignature {
            system_static_hash: stable_hash_str(system_static),
            tools_hash: stable_hash_str(&tools_encoded),
            messages_hash: stable_hash_str(&encoded_messages),
            message_hashes,
            message_count: messages.len(),
            tool_count: tools.len(),
            system_static_chars: system_static.chars().count(),
            tools_json_chars: tools_encoded.len(),
            messages_json_chars: raw_counter.0,
            ephemeral_hash: if dynamic_trimmed.is_empty() {
                None
            } else {
                Some(stable_hash_str(dynamic_trimmed))
            },
            ephemeral_chars: dynamic_trimmed.chars().count(),
            ephemeral_message_count: usize::from(!dynamic_trimmed.is_empty()),
        }
    }
}

impl App {
    pub(super) fn kv_cache_signatures_prefix_match(
        current: &KvCacheRequestSignature,
        previous: &KvCacheRequestSignature,
    ) -> bool {
        if previous.message_count > current.message_count {
            return false;
        }
        if !previous.message_hashes.is_empty() && !current.message_hashes.is_empty() {
            return current.message_hashes.len() >= previous.message_hashes.len()
                && current.message_hashes[..previous.message_hashes.len()]
                    == previous.message_hashes;
        }
        if previous.message_count == current.message_count {
            current.messages_hash == previous.messages_hash
        } else {
            false
        }
    }
}

impl App {
    pub(super) fn kv_cache_common_prefix_messages(
        current: &KvCacheRequestSignature,
        previous: &KvCacheRequestSignature,
    ) -> usize {
        current
            .message_hashes
            .iter()
            .zip(previous.message_hashes.iter())
            .take_while(|(current, previous)| current == previous)
            .count()
    }
}

/// Counts serialized bytes without retaining them.
struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buffer.len());
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn stable_hash_str(value: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn ratio_pct(numerator: u64, denominator: u64) -> u8 {
    if denominator == 0 {
        0
    } else {
        ((numerator as f32 / denominator as f32) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    }
}

#[cfg(test)]
mod signature_tests {
    use super::*;
    use crate::alphacode_tui::message::cache_relevant_messages;

    fn messages(count: usize) -> Vec<Message> {
        (0..count)
            .map(|index| {
                if index % 2 == 0 {
                    Message::user(&format!("question {index} with some payload text"))
                } else {
                    Message::assistant_text(&format!("answer {index} with some payload text"))
                }
            })
            .collect()
    }

    #[test]
    fn single_pass_signature_matches_the_naive_computation() {
        let messages = messages(40);
        let tools: Vec<ToolDefinition> = Vec::new();
        let signature =
            App::kv_cache_request_signature(&messages, &tools, "static prompt", "dynamic");

        // The values this signature exposes to cache diagnostics must stay
        // byte-identical to the straightforward computation.
        let naive_messages_hash =
            stable_hash_str(&serde_json::to_string(&cache_relevant_messages(&messages)).unwrap());
        let naive_message_hashes: Vec<u64> = messages
            .iter()
            .map(|message| {
                stable_hash_str(
                    &serde_json::to_string(&cache_relevant_message_value(message)).unwrap(),
                )
            })
            .collect();
        assert_eq!(signature.messages_hash, naive_messages_hash);
        assert_eq!(signature.message_hashes, naive_message_hashes);
        assert_eq!(
            signature.messages_json_chars,
            serde_json::to_string(&messages).unwrap().len()
        );
        assert_eq!(signature.message_count, messages.len());
    }

    #[test]
    fn appended_messages_keep_the_prefix_match() {
        let base = messages(10);
        let tools: Vec<ToolDefinition> = Vec::new();
        let previous = App::kv_cache_request_signature(&base, &tools, "static", "dynamic");
        let mut grown = base.clone();
        grown.push(Message::user("one more question"));
        let current = App::kv_cache_request_signature(&grown, &tools, "static", "dynamic");
        assert!(App::kv_cache_signatures_prefix_match(&current, &previous));
        assert_eq!(
            App::kv_cache_common_prefix_messages(&current, &previous),
            base.len()
        );
    }
}
