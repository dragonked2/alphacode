//! Failover.
use super::*;

impl App {
    pub(super) fn format_failover_count(value: usize) -> String {
        match value {
            0..=999 => value.to_string(),
            1_000..=999_999 => format!("{:.1}k", value as f64 / 1_000.0),
            _ => format!("{:.1}M", value as f64 / 1_000_000.0),
        }
    }
}

impl App {
    pub(super) fn format_failover_input_summary(
        prompt: &crate::provider::ProviderFailoverPrompt,
    ) -> String {
        format!(
            "about {} input tokens (~{} chars)",
            Self::format_failover_count(prompt.estimated_input_tokens),
            Self::format_failover_count(prompt.estimated_input_chars),
        )
    }
}

impl App {
    /// Name the failover mode actually in force.
    ///
    /// This used to hard-code `manual`, which told a user running the shipped
    /// `countdown` default to set the very mode they were already in.
    pub(super) fn failover_config_hint() -> String {
        let mode = crate::config::Config::load()
            .provider
            .cross_provider_failover
            .as_str();
        format!(
            "Cross-provider failover is \"{mode}\". Set [provider].cross_provider_failover = \"{mode}\" in ~/.alphacode/config.toml, or export ALPHACODE_CROSS_PROVIDER_FAILOVER={mode}. Pick \"manual\" to be asked before your prompt is resent elsewhere."
        )
    }
}

impl App {
    /// Shared post-switch bookkeeping for every local model/provider switch
    /// path (/model, model cycling, failover, post-login activation).
    ///
    /// Centralized so all paths agree on what a switch means: reset provider
    /// session ids, drop upstream/status details, invalidate the model picker
    /// cache, update the context limit, recompute the session provider key,
    /// and persist the session. Returns the active model after the switch.
    ///
    /// `model_request` is the original request string (it may carry an
    /// explicit provider prefix like `openrouter:`); for provider-level
    /// switches without a model request, pass the active model name.
    pub(in crate::alphacode_tui::tui::app) fn finalize_model_switch(
        &mut self,
        model_request: &str,
    ) -> String {
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        self.upstream_provider = None;
        self.status_detail = None;
        self.invalidate_model_picker_cache();
        let active_model = self.provider.model();
        self.update_context_limit_for_model(&active_model);
        self.session.provider_key =
            crate::provider::MultiProvider::session_provider_key_after_model_switch(
                model_request,
                self.provider.name(),
                self.session.provider_key.as_deref(),
            );
        self.session.model = Some(active_model.clone());
        self.session.reasoning_effort = self.provider.reasoning_effort();
        crate::alphacode_app_core::session_effort::record_session_effort(
            &self.session.id,
            self.session.reasoning_effort.as_deref(),
        );
        if let Err(e) = self.session.save() {
            crate::logging::warn(&format!("Failed to save session: {e}"));
        }
        active_model
    }
}

impl App {
    pub(super) fn apply_provider_switch_for_failover(
        &mut self,
        prompt: &crate::provider::ProviderFailoverPrompt,
    ) -> anyhow::Result<String> {
        self.provider
            .switch_active_provider_to(&prompt.to_provider)?;
        let active_model = self.provider.model();
        Ok(self.finalize_model_switch(&active_model))
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn cancel_pending_provider_failover(
        &mut self,
        notice: impl Into<String>,
    ) {
        let Some(pending) = self.pending_provider_failover.take() else {
            return;
        };
        self.push_display_message(DisplayMessage::system(format!(
            "⏸ Canceled provider auto-switch - kept {} active.\n\nYou can switch manually with /model, then resend. {}",
            pending.prompt.from_label,
            Self::failover_config_hint(),
        )));
        self.set_status_notice(notice);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn maybe_progress_provider_failover_countdown(
        &mut self,
    ) -> bool {
        let Some(pending) = self.pending_provider_failover.clone() else {
            return false;
        };
        if self.is_processing {
            return false;
        }
        let now = Instant::now();
        if now < pending.deadline {
            let remaining = pending.deadline.saturating_duration_since(now).as_secs() + 1;
            self.set_status_notice(format!(
                "Provider auto-switch → {} in {}s (Esc to cancel)",
                pending.prompt.to_label, remaining
            ));
            return true;
        }

        self.pending_provider_failover = None;
        match self.apply_provider_switch_for_failover(&pending.prompt) {
            Ok(active_model) => {
                self.push_display_message(DisplayMessage::system(format!(
                    "⚡ Auto-switched provider after countdown: {} → {}.\n\nResending {} on model {}.\n\n{}",
                    pending.prompt.from_label,
                    pending.prompt.to_label,
                    Self::format_failover_input_summary(&pending.prompt),
                    active_model,
                    Self::failover_config_hint(),
                )));
                self.set_status_notice(format!(
                    "Provider → {} (retrying)",
                    pending.prompt.to_label
                ));
                self.pending_turn = true;
                true
            }
            Err(error) => {
                self.push_display_message(DisplayMessage::error(format!(
                    "Failed to switch provider to {}: {}",
                    pending.prompt.to_label, error
                )));
                self.set_status_notice("Provider switch failed");
                true
            }
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_provider_failover_prompt(
        &mut self,
        prompt: crate::provider::ProviderFailoverPrompt,
    ) {
        let input_summary = Self::format_failover_input_summary(&prompt);
        let manual_message = format!(
            "⚠ {} became unavailable - alphacode did not resend your prompt to {} automatically.\n\nReason: {}\n\nRetrying elsewhere would send {}.\n\nTo switch manually now, use /model and pick a model from {}, then resend. {}",
            prompt.from_label,
            prompt.to_label,
            prompt.reason,
            input_summary,
            prompt.to_label,
            Self::failover_config_hint(),
        );

        match crate::config::Config::load()
            .provider
            .cross_provider_failover
        {
            crate::config::CrossProviderFailoverMode::Manual if !self.is_remote => {
                self.push_display_message(DisplayMessage::system(manual_message));
                self.set_status_notice(format!(
                    "{} unavailable; switch manually if desired",
                    prompt.from_label
                ));
            }
            crate::config::CrossProviderFailoverMode::Countdown if !self.is_remote => {
                self.pending_provider_failover = Some(super::super::PendingProviderFailover {
                    prompt: prompt.clone(),
                    deadline: Instant::now() + Duration::from_secs(3),
                });
                self.push_display_message(DisplayMessage::system(format!(
                    "⚠ {} became unavailable - alphacode will switch to {} in 3 seconds unless you cancel.\n\nReason: {}\n\nRetrying would send {}. Press Esc to cancel.\n\n{}",
                    prompt.from_label,
                    prompt.to_label,
                    prompt.reason,
                    input_summary,
                    Self::failover_config_hint(),
                )));
                self.set_status_notice(format!(
                    "Provider auto-switch → {} in 3s (Esc to cancel)",
                    prompt.to_label
                ));
            }
            _ => {
                self.push_display_message(DisplayMessage::system(format!(
                    "{}\n\nAutomatic countdown switching is only available in local sessions right now.",
                    manual_message,
                )));
                self.set_status_notice(format!(
                    "{} unavailable; manual switch suggested",
                    prompt.from_label
                ));
            }
        }
    }
}

impl App {
    /// The model routes to consider when computing an error fallback, working in
    /// both local and remote sessions. Mirrors the model-picker's route source so
    /// the offered fallback matches what `/model` would show.
    pub(super) fn fallback_candidate_routes(&self) -> Vec<crate::provider::ModelRoute> {
        if self.is_remote {
            if !self.remote_model_options.is_empty() {
                self.remote_model_options.clone()
            } else {
                self.build_remote_model_routes_fallback()
            }
        } else {
            self.provider.model_routes()
        }
    }
}

impl App {
    /// The api_method string of the route currently in use, used to exclude the
    /// failed route and to recognize same-model/different-method alternatives.
    pub(super) fn current_route_api_method(&self) -> Option<String> {
        if self.is_remote {
            return self.session.route_api_method.clone();
        }
        // Prefer the explicitly applied route api_method, then derive one from the
        // active OAuth/API-key credential for the dual-auth providers.
        if let Some(method) = self.session.route_api_method.clone() {
            return Some(method);
        }
        let provider_name = self.provider.name().to_ascii_lowercase();
        let credential = self.provider.active_resolved_credential();
        match (provider_name.as_str(), credential) {
            ("claude", Some(crate::alphacode_provider_core::ResolvedCredential::Oauth)) => {
                Some("claude-oauth".to_string())
            }
            ("claude", Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey)) => {
                Some("claude-api".to_string())
            }
            ("openai", Some(crate::alphacode_provider_core::ResolvedCredential::Oauth)) => {
                Some("openai-oauth".to_string())
            }
            ("openai", Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey)) => {
                Some("openai-api".to_string())
            }
            _ => None,
        }
    }
}

impl App {
    pub(super) fn current_provider_label_for_fallback(&self) -> String {
        if self.is_remote {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| "remote".to_string())
        } else {
            self.provider.name().to_string()
        }
    }
}

impl App {
    pub(super) fn current_model_for_fallback(&self) -> String {
        if self.is_remote {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| self.provider.model())
        } else {
            self.provider.model()
        }
    }
}

impl App {
    /// Short label for a route, e.g. "claude-sonnet-4 via OAuth (Anthropic)".
    /// Internal virtual ids are rendered by their product name, and the
    /// meaningless `(auto)` provider tag is dropped.
    pub(super) fn describe_route(route: &crate::provider::ModelRoute) -> String {
        let method = crate::provider::ModelRouteApiMethod::parse(&route.api_method).display_label();
        let model = crate::alphacode_provider_metadata::internal_model_display_name(&route.model)
            .unwrap_or(&route.model);
        let provider = route.provider.trim();
        if provider.is_empty() || provider.eq_ignore_ascii_case("auto") {
            format!("{} via {}", model, method)
        } else {
            format!("{} via {} ({})", model, method, provider)
        }
    }
}

impl App {
    /// After a provider turn error, compute the next best available route and, if
    /// one exists, arm an interactive offer the user can accept with a keypress to
    /// switch and resend. Returns true when an offer was armed.
    ///
    /// This is the manual counterpart to automatic cross-provider failover: it can
    /// switch *auth methods on the same provider* (e.g. from a broken API key to a
    /// working OAuth login), which the automatic path never does.
    ///
    /// Works in both local and remote sessions. Remote offers capture the failed
    /// turn's payload (from the pending retry slot) so accepting the offer can
    /// resend it after the server confirms the route switch; callers must arm the
    /// offer *before* clearing the pending retry state.
    pub(in crate::alphacode_tui::tui::app) fn offer_fallback_after_error(
        &mut self,
        error: &str,
    ) -> bool {
        // Remote sessions resend through the server: capture the failed turn's
        // payload from the pending retry slot while it is still populated.
        let remote_resend = if self.is_remote {
            self.rate_limit_pending_message.as_ref().map(|pending| {
                super::super::FallbackResendPayload {
                    content: pending.content.clone(),
                    images: pending.images.clone(),
                    is_system: pending.is_system,
                    auto_retry: pending.auto_retry,
                    system_reminder: pending.system_reminder.clone(),
                    raw_input: self.last_submitted_input.clone(),
                    pastes: self.last_submitted_pastes.clone(),
                }
            })
        } else {
            None
        };
        self.offer_fallback_after_error_with_payload(error, remote_resend)
    }
}

impl App {
    /// [`Self::offer_fallback_after_error`] with an explicitly captured resend
    /// payload, for callers whose error-cleanup already cleared the pending
    /// retry slot before the offer could be armed.
    pub(in crate::alphacode_tui::tui::app) fn offer_fallback_after_error_with_payload(
        &mut self,
        error: &str,
        remote_resend: Option<super::super::FallbackResendPayload>,
    ) -> bool {
        // Session/tool policy failures survive a model switch; offering a
        // provider fallback misidentifies the cause and invites a futile resend.
        if error.starts_with("Tool '")
            && (error.contains("is not allowed") || error.contains("is disabled"))
        {
            return false;
        }
        // Never compete with the automatic countdown switcher.
        if self.pending_provider_failover.is_some() {
            return false;
        }
        let routes = self.fallback_candidate_routes();
        if routes.is_empty() {
            return false;
        }
        let current_model = self.current_model_for_fallback();
        let current_provider = self.current_provider_label_for_fallback();
        let current_api_method = self.current_route_api_method().unwrap_or_default();

        // A credential failure (expired OAuth session, failed token refresh,
        // broken API key) breaks every route behind that credential, so widen
        // the exclusion set: offering a sibling model on the same broken
        // credential would fail identically.
        let options = crate::provider::FallbackPickOptions {
            credential_failure: crate::provider::error_looks_like_credential_failure(error),
        };
        let Some(index) = crate::provider::pick_next_fallback_route_with_options(
            &routes,
            &current_model,
            &current_provider,
            &current_api_method,
            options,
        ) else {
            return false;
        };
        let route = routes[index].clone();
        let target_label = Self::describe_route(&route);
        let from_method = crate::provider::ModelRouteApiMethod::parse(&current_api_method);
        let from_label = if current_api_method.is_empty() {
            current_provider.clone()
        } else {
            format!("{} via {}", current_provider, from_method.display_label())
        };

        let remote_resend = if self.is_remote { remote_resend } else { None };

        // The raw error was already shown by the caller just above this offer,
        // so only name the failed route here instead of echoing the error text
        // a second time.
        let key_label = crate::alphacode_tui::tui::keybind::fallback_switch_key_label();
        self.push_display_message(DisplayMessage::system(format!(
            "↪ {} failed. Fallback available: press {} to switch to {} and resend.",
            from_label, key_label, target_label,
        )));
        self.set_status_notice(format!(
            "Press {} to switch to {}",
            key_label,
            crate::alphacode_provider_metadata::internal_model_display_name(&route.model)
                .unwrap_or(&route.model)
        ));
        self.pending_fallback_offer = Some(super::super::PendingFallbackOffer {
            selection: crate::provider::RouteSelection::from_model_route(&route),
            target_label,
            from_label,
            remote_resend,
        });
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn clear_pending_fallback_offer(&mut self) {
        self.pending_fallback_offer = None;
        self.pending_fallback_resend = None;
    }
}

impl App {
    /// Whether `model` already is the guardrail reroute target
    /// (`claude-opus-4-8`), tolerating case, `[1m]` suffixes, and dated ids.
    pub(super) fn is_guardrail_reroute_model(model: &str) -> bool {
        let canonical = crate::alphacode_provider_core::model_id::canonical(model);
        crate::alphacode_provider_core::model_id::strip_date_suffix(&canonical)
            == GUARDRAIL_REROUTE_MODEL
    }
}

impl App {
    /// Pick the best available `claude-opus-4-8` route for a guardrail
    /// reroute: native Anthropic OAuth first, then Anthropic API key, then any
    /// other route (aggregators) in catalog order.
    pub(super) fn pick_guardrail_reroute_route(
        routes: &[crate::provider::ModelRoute],
    ) -> Option<&crate::provider::ModelRoute> {
        let mut best: Option<(&crate::provider::ModelRoute, u8)> = None;
        for route in routes {
            if !route.available || !Self::is_guardrail_reroute_model(&route.model) {
                continue;
            }
            let tier = match crate::provider::ModelRouteApiMethod::parse(&route.api_method) {
                crate::provider::ModelRouteApiMethod::ClaudeOAuth => 0,
                crate::provider::ModelRouteApiMethod::AnthropicApiKey => 1,
                _ => 2,
            };
            if best.is_none_or(|(_, best_tier)| tier < best_tier) {
                best = Some((route, tier));
            }
        }
        best.map(|(route, _)| route)
    }
}

impl App {
    /// After a provider guardrail/refusal stop, arm a one-keypress offer to
    /// reroute to the strongest Anthropic route (`claude-opus-4-8`) and resend
    /// the refused request. Guardrail stops are model-side policy refusals:
    /// retrying the same model usually refuses again, while a stronger model
    /// often handles the same legitimate request. Returns true when an offer
    /// was armed (the offer sets its own status notice).
    pub(in crate::alphacode_tui::tui::app) fn offer_guardrail_reroute(&mut self) -> bool {
        // Never compete with the automatic countdown switcher or an offer
        // already armed by the error path.
        if self.pending_provider_failover.is_some() || self.pending_fallback_offer.is_some() {
            return false;
        }
        let current_model = self.current_model_for_fallback();
        // Already on the reroute target: nothing stronger to offer.
        if Self::is_guardrail_reroute_model(&current_model) {
            return false;
        }
        let routes = self.fallback_candidate_routes();
        let Some(route) = Self::pick_guardrail_reroute_route(&routes).cloned() else {
            return false;
        };

        // Capture the refused turn's payload so accepting the offer can
        // resend it after the route switch (remote sessions resend through
        // the server; local sessions resend via pending_turn).
        let remote_resend = if self.is_remote {
            self.rate_limit_pending_message.as_ref().map(|pending| {
                super::super::FallbackResendPayload {
                    content: pending.content.clone(),
                    images: pending.images.clone(),
                    is_system: pending.is_system,
                    auto_retry: pending.auto_retry,
                    system_reminder: pending.system_reminder.clone(),
                    raw_input: self.last_submitted_input.clone(),
                    pastes: self.last_submitted_pastes.clone(),
                }
            })
        } else {
            None
        };

        let target_label = Self::describe_route(&route);
        let current_provider = self.current_provider_label_for_fallback();
        let current_api_method = self.current_route_api_method().unwrap_or_default();
        let from_method = crate::provider::ModelRouteApiMethod::parse(&current_api_method);
        let from_label = if current_api_method.is_empty() {
            format!(
                "{} ({})",
                crate::alphacode_provider_metadata::internal_model_display_name(&current_model)
                    .unwrap_or(&current_model),
                current_provider
            )
        } else {
            format!(
                "{} ({} via {})",
                crate::alphacode_provider_metadata::internal_model_display_name(&current_model)
                    .unwrap_or(&current_model),
                current_provider,
                from_method.display_label()
            )
        };

        let key_label = crate::alphacode_tui::tui::keybind::fallback_switch_key_label();
        self.push_display_message(DisplayMessage::system(format!(
            "↪ Reroute available: press {} to switch to {} and resend this request.\n\nGuardrail refusals are model-side; a stronger model often handles the same request.",
            key_label, target_label,
        )));
        self.set_status_notice(format!(
            "Press {} to reroute to {}",
            key_label,
            crate::alphacode_provider_metadata::internal_model_display_name(&route.model)
                .unwrap_or(&route.model)
        ));
        self.pending_fallback_offer = Some(super::super::PendingFallbackOffer {
            selection: crate::provider::RouteSelection::from_model_route(&route),
            target_label,
            from_label,
            remote_resend,
        });
        true
    }
}

impl App {
    /// Apply the armed fallback offer: switch to the alternative route and resend
    /// the failed turn. Returns true when an offer was present and consumed.
    ///
    /// Local sessions switch the provider route directly and queue a local
    /// resend. Remote sessions stage the route selection for the remote
    /// dispatcher (which sends `SetRoute` to the server) and stage the failed
    /// payload for resend once the server confirms the switch.
    pub(in crate::alphacode_tui::tui::app) fn apply_pending_fallback_offer(&mut self) -> bool {
        let Some(offer) = self.pending_fallback_offer.take() else {
            return false;
        };

        if self.is_remote {
            self.upstream_provider = None;
            self.status_detail = None;
            // Track the method we are switching to so subsequent fallback picks
            // know the active credential path (remote sessions have no other
            // client-side route bookkeeping).
            self.session.route_api_method = Some(offer.selection.api_method.clone());
            self.pending_route_selection = Some(offer.selection);
            self.pending_fallback_resend = offer.remote_resend;
            self.push_display_message(DisplayMessage::system(format!(
                "↪ Switching to {} and resending (was {}).",
                offer.target_label, offer.from_label,
            )));
            self.set_status_notice(format!("Switching → {} (will retry)", offer.target_label));
            return true;
        }

        match self.provider.set_route_selection(&offer.selection) {
            Ok(()) => {
                let spec = offer.selection.routed_model_spec();
                self.provider_session_id = None;
                self.session.provider_session_id = None;
                self.upstream_provider = None;
                self.status_detail = None;
                self.invalidate_model_picker_cache();
                let active_model = self.provider.model();
                self.update_context_limit_for_model(&active_model);
                self.session.provider_key =
                    crate::provider::MultiProvider::session_provider_key_after_model_switch(
                        &spec,
                        self.provider.name(),
                        self.session.provider_key.as_deref(),
                    );
                self.session.model = Some(active_model.clone());
                self.session.route_api_method = Some(offer.selection.api_method.clone());
                if let Err(e) = self.session.save() {
                    crate::logging::warn(&format!("Failed to save session: {e}"));
                }
                self.push_display_message(DisplayMessage::system(format!(
                    "↪ Switched to {} and resending (was {}).",
                    offer.target_label, offer.from_label,
                )));
                self.set_status_notice(format!(
                    "Switched → {} (retrying)",
                    crate::alphacode_provider_metadata::internal_model_display_name(&active_model)
                        .unwrap_or(&active_model)
                ));
                self.pending_turn = true;
                true
            }
            Err(error) => {
                self.push_display_message(DisplayMessage::error(format!(
                    "Failed to switch to {}: {}",
                    offer.target_label, error
                )));
                self.set_status_notice("Fallback switch failed");
                true
            }
        }
    }
}
