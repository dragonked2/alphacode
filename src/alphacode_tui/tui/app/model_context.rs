use super::*;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Reroute target offered after a provider guardrail/refusal stop. Guardrail
/// refusals are model-side policy stops, so retrying the same model rarely
/// helps; hopping to the strongest Anthropic route often does.
const GUARDRAIL_REROUTE_MODEL: &str = "claude-opus-4-8";

/// Keep diagnostics intact for recovery and logs while showing only a concise
/// first-line summary in the conversation transcript.
fn concise_error_summary(error: &str) -> String {
    const MAX_WIDTH: usize = 132;

    let first_line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("The request could not be completed.");
    let summary = first_line
        .strip_prefix("Error: ")
        .or_else(|| first_line.strip_prefix("error: "))
        .unwrap_or(first_line)
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim_end();
    let summary = if summary.is_empty() {
        "The request could not be completed."
    } else {
        summary
    };

    if UnicodeWidthStr::width(summary) <= MAX_WIDTH {
        return summary.to_string();
    }

    let mut width = 0usize;
    let mut end = 0usize;
    for (index, character) in summary.char_indices() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if width.saturating_add(character_width) > MAX_WIDTH.saturating_sub(1) {
            break;
        }
        width += character_width;
        end = index + character.len_utf8();
    }
    format!("{}…", summary[..end].trim_end())
}

fn error_has_extra_details(error: &str) -> bool {
    error.lines().filter(|line| !line.trim().is_empty()).count() > 1
        || UnicodeWidthStr::width(error) > 180
}

fn show_expandable_error_details(summary: &str, error: &str) {
    if error_has_extra_details(error) {
        // The transcript keeps only the summary; the toast is the only
        // in-session copy of the full error, so it must not expire on
        // the default toast clock.
        crate::alphacode_tui::tui::ui_error_toast::push_error_with_diagnostics(
            summary.to_string(),
            error.to_string(),
        );
    }
}

impl App {
    pub(super) fn cycle_model(&mut self, direction: i8) {
        let models = self.provider.available_models_for_switching();
        if models.is_empty() {
            self.push_display_message(DisplayMessage::error(
                "Model switching is not available for this provider.",
            ));
            self.set_status_notice("Model switching not available");
            return;
        }

        let current = self.provider.model();
        let current_index = models.iter().position(|m| *m == current).unwrap_or(0);

        let len = models.len();
        let next_index = if direction >= 0 {
            (current_index + 1) % len
        } else {
            (current_index + len - 1) % len
        };
        let next_model = models[next_index].clone();

        match self.provider.set_model(&next_model) {
            Ok(()) => {
                self.finalize_model_switch(&next_model);
                let auth_suffix = self
                    .provider
                    .active_auth_method_label()
                    .map(|method| format!(" (via {})", method))
                    .unwrap_or_default();
                let pretty_next =
                    crate::alphacode_provider_metadata::internal_model_display_name(&next_model)
                        .unwrap_or(&next_model)
                        .to_string();
                self.push_display_message(DisplayMessage::system(format!(
                    "✓ Switched to model: {}{}",
                    pretty_next, auth_suffix
                )));
                self.set_status_notice(format!("Model → {}", pretty_next));
            }
            Err(e) => {
                self.push_display_message(DisplayMessage::error(format!(
                    "Failed to switch model: {}",
                    e
                )));
                self.set_status_notice("Model switch failed");
            }
        }
    }

    pub(super) fn cycle_effort(&mut self, direction: i8) {
        if self.is_remote {
            self.set_status_notice("Connect to the server to change effort");
            return;
        }
        let efforts = self.provider.available_efforts();
        if efforts.is_empty() {
            self.set_status_notice("Reasoning effort not available for this provider");
            return;
        }

        let current = self.provider.reasoning_effort();
        let len = efforts.len();
        let Some(next_index) = crate::alphacode_provider_core::reasoning::next_effort_index(
            &efforts,
            current.as_deref(),
            direction,
        ) else {
            return;
        };

        let next_effort = efforts[next_index];
        if Some(next_effort.to_string()) == current {
            let label = effort_display_label(next_effort);
            self.set_status_notice(format!(
                "Effort: {} (already at {})",
                label,
                if direction > 0 { "max" } else { "min" }
            ));
            return;
        }

        match self.provider.set_reasoning_effort(next_effort) {
            Ok(()) => {
                self.persist_local_reasoning_effort();
                let effective = self.provider.reasoning_effort();
                let label = effective
                    .as_deref()
                    .map(effort_display_label)
                    .unwrap_or("default");
                let index = effective
                    .as_deref()
                    .and_then(|effort| efforts.iter().position(|value| *value == effort))
                    .unwrap_or(next_index);
                let bar = effort_bar(index, len);
                self.set_status_notice(format!("Effort: {} {}", label, bar));
            }
            Err(e) => {
                self.set_status_notice(format!("Effort switch failed: {}", e));
            }
        }
    }

    pub(super) fn persist_local_reasoning_effort(&mut self) {
        self.record_local_reasoning_effort();
        self.invalidate_model_picker_cache();
        if let Err(error) = self.session.save() {
            self.push_display_message(DisplayMessage::error(format!(
                "Effort changed, but the session could not be saved: {error}"
            )));
        }
    }

    pub(super) fn record_local_reasoning_effort(&mut self) {
        self.session.reasoning_effort = self.provider.reasoning_effort();
        crate::alphacode_app_core::session_effort::record_session_effort(
            &self.session.id,
            self.session.reasoning_effort.as_deref(),
        );
    }

    pub(super) fn note_remote_effort_request(&mut self, id: u64, effort: String) {
        self.remote_effort_requests.insert(id);
        self.remote_requested_reasoning_effort = Some((id, effort));
        self.invalidate_model_picker_cache();
    }

    pub(super) fn update_context_limit_for_model(&mut self, model: &str) {
        let limit = if self.is_remote {
            crate::provider::context_limit_for_model_with_provider(
                model,
                self.remote_provider_name.as_deref(),
            )
            .unwrap_or_else(|| self.provider.context_window())
        } else {
            self.provider.context_window()
        };
        self.context_limit = limit as u64;
        self.context_warning_shown = false;

        // Also update compaction manager's budget
        {
            let compaction = self.registry.compaction();
            if let Ok(mut manager) = compaction.try_write() {
                manager.set_budget(limit);
                // Keep the model's absolute compaction trigger paired with
                // its window (the free route compacts at its working-set
                // limit, not at a percentage of its 2M window). Resolved
                // from the model string so remote mode — where the local
                // provider is a stub — gets the same value.
                manager.set_compaction_trigger_tokens(
                    crate::alphacode_provider_metadata::free_pool::free_model_compaction_trigger(
                        model,
                    ),
                );
            };
        }
    }

    pub(super) fn effective_context_tokens_from_usage(
        &self,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) -> u64 {
        let provider_name = if self.is_remote {
            self.remote_provider_name.clone().unwrap_or_default()
        } else {
            self.provider.name().to_string()
        };

        // Shared heuristic (alphacode-compaction-core): keeps the sidebar figure
        // consistent with the compaction manager's observed-token feed.
        crate::compaction::effective_context_tokens_from_usage(
            &provider_name,
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
        )
    }

    pub(super) fn current_stream_context_tokens(&self) -> Option<u64> {
        if self.streaming.streaming_input_tokens == 0 {
            return None;
        }
        // After a compaction event the last usage report describes the old,
        // pre-compaction message list; report "unknown" so the UI falls back
        // to the local estimate over the new active messages (issue #441).
        if self.streaming.streaming_context_stale {
            return None;
        }
        Some(self.effective_context_tokens_from_usage(
            self.streaming.streaming_input_tokens,
            self.streaming.streaming_cache_read_tokens,
            self.streaming.streaming_cache_creation_tokens,
        ))
    }

    /// Apply a provider usage report's input/cache counters to the streaming
    /// state, with per-call reset semantics.
    ///
    /// Providers merge `Option` cache counters across repeated snapshots of
    /// the *same* call, but the first report of a *new* call must replace the
    /// counters wholesale: some gateways (e.g. deepseek via opencode-go) only
    /// report `cache_read_input_tokens` on some calls, and a stale cache-read
    /// figure from a previous call would otherwise be added on top of the new
    /// call's input tokens, inflating the context display (issue #441).
    ///
    /// Returns true when any input/cache counter changed.
    pub(super) fn apply_stream_usage_input_report(
        &mut self,
        input_tokens: Option<u64>,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) -> bool {
        let mut usage_changed = false;
        let has_any_report = input_tokens.is_some()
            || cache_read_input_tokens.is_some()
            || cache_creation_input_tokens.is_some();
        if self.streaming.streaming_usage_call_reset_pending && has_any_report {
            self.streaming.streaming_usage_call_reset_pending = false;
            self.streaming.streaming_cache_read_tokens = None;
            self.streaming.streaming_cache_creation_tokens = None;
            usage_changed = true;
        }
        if let Some(input) = input_tokens {
            self.streaming.streaming_input_tokens = input;
            usage_changed = true;
        }
        if cache_read_input_tokens.is_some() {
            self.streaming.streaming_cache_read_tokens = cache_read_input_tokens;
            usage_changed = true;
        }
        if cache_creation_input_tokens.is_some() {
            self.streaming.streaming_cache_creation_tokens = cache_creation_input_tokens;
            usage_changed = true;
        }
        if usage_changed {
            // Fresh provider usage describes the current active message list
            // again, so the stream-derived context figure is trustworthy.
            self.streaming.streaming_context_stale = false;
        }
        usage_changed
    }

    /// Mark the start of a new provider API call for usage accounting: the
    /// next usage report replaces (rather than merges into) the cache
    /// counters. See [`Self::apply_stream_usage_input_report`].
    pub(super) fn mark_stream_usage_call_boundary(&mut self) {
        self.streaming.streaming_usage_call_reset_pending = true;
    }

    pub(super) fn update_compaction_usage_from_stream(&mut self) {
        if self.is_remote || !self.provider.uses_alphacode_compaction() {
            return;
        }
        let Some(tokens) = self.current_stream_context_tokens() else {
            return;
        };
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.update_observed_input_tokens(tokens);
        };
    }

    pub(super) fn handle_usage_report(&mut self, results: Vec<crate::usage::ProviderUsage>) {
        self.usage_report_refreshing = false;
        self.clear_usage_transient_ui();
        self.upsert_usage_display_card(Self::format_usage_display_card(
            &results,
            false,
            results.len(),
            results.len(),
            false,
        ));
        if results.is_empty() {
            self.set_status_notice("Usage → no connected providers");
        } else {
            self.set_status_notice("Usage → updated");
        }
    }

    pub(super) fn handle_usage_report_progress(
        &mut self,
        progress: crate::usage::ProviderUsageProgress,
    ) {
        self.usage_report_refreshing = !progress.done;
        self.clear_usage_transient_ui();
        self.upsert_usage_display_card(Self::format_usage_display_card(
            &progress.results,
            !progress.done,
            progress.completed,
            progress.total,
            progress.from_cache,
        ));

        if progress.done {
            if progress.results.is_empty() {
                self.set_status_notice("Usage → no connected providers");
            } else {
                self.set_status_notice("Usage → updated");
            }
        } else if progress.from_cache && progress.total == 0 {
            self.set_status_notice("Usage → showing cached data, refreshing");
        } else if progress.total > 0 {
            self.set_status_notice(format!(
                "Usage → refreshing {}/{}",
                progress.completed.min(progress.total),
                progress.total
            ));
        } else {
            self.set_status_notice("Usage → refreshing");
        }
    }

    pub(super) fn push_usage_loading_card(&mut self) {
        self.clear_usage_transient_ui();
        self.push_display_message(DisplayMessage::usage(Self::format_usage_display_card(
            &[],
            true,
            0,
            0,
            false,
        )));
    }

    fn clear_usage_transient_ui(&mut self) {
        self.inline_view_state = None;
        self.usage_overlay = None;
        if self
            .inline_interactive_state
            .as_ref()
            .map(|picker| picker.kind == crate::alphacode_tui::tui::PickerKind::Usage)
            .unwrap_or(false)
        {
            self.inline_interactive_state = None;
        }
    }

    fn upsert_usage_display_card(&mut self, content: String) {
        let existing = self.display_messages.iter().rposition(|message| {
            message.role == "usage" && message.title.as_deref() == Some("Usage")
        });
        if let Some(idx) = existing {
            self.replace_display_message_title_and_content(idx, Some("Usage".to_string()), content);
        } else {
            self.push_display_message(DisplayMessage::usage(content));
        }
    }

    fn format_usage_display_card(
        reports: &[crate::usage::ProviderUsage],
        refreshing: bool,
        completed: usize,
        total: usize,
        from_cache: bool,
    ) -> String {
        let mut lines = Vec::new();

        if refreshing {
            if total > 0 {
                lines.push(format!(
                    "# Refreshing usage ({}/{})",
                    completed.min(total),
                    total
                ));
            } else if from_cache {
                lines.push("# Showing cached usage while refreshing".to_string());
            } else {
                lines.push("# Refreshing usage".to_string());
            }
            lines.push("Checking connected provider limits...".to_string());
            if !reports.is_empty() {
                lines.push(String::new());
            }
        } else if reports.is_empty() {
            lines.push("# No connected providers".to_string());
            lines.push(
                "Use `/login claude` or `/login openai`, then run `/usage` again.".to_string(),
            );
            return lines.join("\n");
        } else {
            lines.push(format!("# Usage updated · {} source(s)", reports.len()));
            lines.push(String::new());
        }

        for (idx, provider) in reports.iter().enumerate() {
            if idx > 0 {
                lines.push(String::new());
            }
            lines.push(Self::format_usage_provider_summary(provider));

            if let Some(error) = &provider.error {
                lines.push(format!("  error: {}", error));
                continue;
            }

            if provider.hard_limit_reached {
                lines.push("  hard limit reached".to_string());
            }

            if provider.limits.is_empty() && provider.extra_info.is_empty() {
                lines.push("  no usage data available".to_string());
                continue;
            }

            for limit in &provider.limits {
                let reset = limit
                    .resets_at
                    .as_deref()
                    .map(crate::usage::format_reset_time)
                    .map(|value| format!(" · resets in {}", value))
                    .unwrap_or_default();
                lines.push(format!(
                    "  {}: {}{}",
                    limit.name,
                    crate::usage::format_usage_bar(limit.usage_percent, 14),
                    reset
                ));
            }

            for (key, value) in &provider.extra_info {
                lines.push(format!("  {}: {}", key, value));
            }
        }

        lines.join("\n")
    }

    fn format_usage_provider_summary(provider: &crate::usage::ProviderUsage) -> String {
        if provider.error.is_some() {
            return format!("! {} - error", provider.provider_name);
        }
        if provider.hard_limit_reached {
            return format!("! {} - hard limit", provider.provider_name);
        }

        let max_percent = provider
            .limits
            .iter()
            .map(|limit| limit.usage_percent)
            .fold(0.0_f32, f32::max);
        if max_percent >= 90.0 {
            format!("! {} - {:.0}% used", provider.provider_name, max_percent)
        } else if max_percent >= 70.0 {
            format!("~ {} - {:.0}% used", provider.provider_name, max_percent)
        } else if provider.limits.is_empty() && provider.extra_info.is_empty() {
            format!("{} - no data", provider.provider_name)
        } else if max_percent > 0.0 {
            format!("+ {} - {:.0}% used", provider.provider_name, max_percent)
        } else {
            format!("+ {} - available", provider.provider_name)
        }
    }

    pub(super) fn run_fix_command(&mut self) {
        let mut actions: Vec<String> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let last_error = self.last_stream_error.clone();
        let context_error = last_error
            .as_deref()
            .map(is_context_limit_error)
            .unwrap_or(false);

        let repaired = self.repair_missing_tool_outputs();
        if repaired > 0 {
            actions.push(format!("Recovered {} missing tool output(s).", repaired));
        }

        if self.summarize_tool_results_missing().is_some() {
            self.recover_session_without_tools();
            actions.push("Created a recovery session with text-only history.".to_string());
        }

        if self.provider_session_id.is_some() || self.session.provider_session_id.is_some() {
            self.provider_session_id = None;
            self.session.provider_session_id = None;
            actions.push("Reset provider session resume state.".to_string());
        }

        if !self.is_remote && self.provider.supports_compaction() {
            let observed_tokens = self
                .current_stream_context_tokens()
                .or_else(|| context_error.then_some(self.context_limit));
            let compaction = self.registry.compaction();
            match compaction.try_write() {
                Ok(mut manager) => {
                    let mut provider_messages = self.materialized_provider_messages();
                    if let Some(tokens) = observed_tokens {
                        manager.update_observed_input_tokens(tokens);
                    }
                    let usage = manager.context_usage_with(&provider_messages);
                    if usage > 1.5 {
                        let recovery = manager.recover_within_budget(&mut provider_messages);
                        match recovery.dropped {
                            Some(dropped) if dropped > 0 => {
                                self.sync_session_compaction_state_from_manager(&manager);
                                actions.push(format!(
                                    "Emergency compaction: dropped {} old messages (context was at {:.0}%).",
                                    dropped,
                                    usage * 100.0
                                ));
                            }
                            Some(_) => {}
                            None => {
                                notes.push("Hard compaction failed.".to_string());
                            }
                        }
                        if recovery.truncated > 0 {
                            self.messages = provider_messages.clone();
                            actions.push(format!(
                                "Emergency truncation: shortened {} large tool result(s) to fit context.",
                                recovery.truncated
                            ));
                        }
                    } else {
                        match manager.force_compact_with(&provider_messages, self.provider.clone())
                        {
                            Ok(()) => {
                                actions.push("Started background context compaction.".to_string())
                            }
                            Err(reason) => match manager.hard_compact_with(&provider_messages) {
                                Ok(dropped) => {
                                    self.sync_session_compaction_state_from_manager(&manager);
                                    actions.push(format!(
                                            "Emergency compaction: dropped {} old messages (normal compaction failed: {}).",
                                            dropped, reason
                                        ));
                                }
                                Err(hard_reason) => {
                                    notes.push(format!(
                                        "Compaction not started: {}. Emergency fallback: {}",
                                        reason, hard_reason
                                    ));
                                }
                            },
                        }
                    }
                }
                Err(_) => notes.push("Could not access compaction manager (busy).".to_string()),
            };
        } else {
            notes.push("Compaction is unavailable for this provider.".to_string());
        }

        self.context_warning_shown = false;
        self.last_stream_error = None;
        self.set_status_notice("Fix applied");

        let mut content = String::from("Fix Results:\n");
        if actions.is_empty() {
            content.push_str("• No structural issues detected.\n");
        } else {
            for action in &actions {
                content.push_str(&format!("• {}\n", action));
            }
        }
        for note in &notes {
            content.push_str(&format!("• {}\n", note));
        }
        if let Some(last_error) = &last_error {
            content.push_str(&format!(
                "\nLast error: {}",
                crate::util::truncate_str(last_error, 200)
            ));
        }
        self.push_display_message(DisplayMessage::system(content));
    }
}

#[path = "model_context/failover.rs"]
mod failover;

#[path = "model_context/error_recovery.rs"]
mod error_recovery;

#[path = "model_context/model_selection.rs"]
mod model_selection;
pub(super) use model_selection::append_model_name_diff;
pub(super) use model_selection::format_model_refresh_summary;
pub(super) use model_selection::handle_model_command;
pub(super) use model_selection::is_refresh_model_list_command;
pub(super) use model_selection::model_switch_failure_message;
pub(super) use model_selection::no_models_available_message;
pub(super) use model_selection::unavailable_model_route_message;

#[cfg(test)]
pub(crate) use model_selection::model_switch_unavailable_message;
