//! Widget identity.
use super::*;

impl App {
    pub(super) fn sanitize_remote_model_hint(model: Option<String>) -> Option<String> {
        model
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("unknown"))
    }
}

impl App {
    pub(super) fn configured_remote_provider_hint(&self) -> Option<String> {
        std::env::var("ALPHACODE_PROVIDER")
            .ok()
            .or_else(|| crate::config::config().provider.default_provider.clone())
            .map(|provider| provider.trim().to_string())
            .filter(|provider| !provider.is_empty())
    }
}

impl App {
    pub(super) fn configured_remote_model_hint(&self) -> Option<String> {
        Self::sanitize_remote_model_hint(
            std::env::var("ALPHACODE_MODEL")
                .ok()
                .or_else(|| crate::config::config().provider.default_model.clone()),
        )
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn effective_remote_provider_model(
        &self,
    ) -> Option<String> {
        Self::sanitize_remote_model_hint(self.remote_provider_model.clone())
            .or_else(|| Self::sanitize_remote_model_hint(self.session.model.clone()))
            .or_else(|| self.configured_remote_model_hint())
    }
}

impl App {
    /// Provider/model identity used for reasoning-effort UI decisions in remote
    /// mode. Prefers the server-reported values, falling back to the same hints
    /// the header uses (session stub, `ALPHACODE_MODEL`, config default) so effort
    /// cycling works during the pre-History bootstrap window instead of
    /// reporting "not available" until the server payload settles.
    pub(in crate::alphacode_tui::tui::app) fn remote_effort_identity(
        &self,
    ) -> (Option<String>, Option<String>) {
        let model = self.effective_remote_provider_model();
        let provider = self.remote_provider_name.clone().or_else(|| {
            model
                .as_deref()
                .and_then(|model| {
                    crate::provider::provider_for_model_with_hint(model, None).map(str::to_string)
                })
                .or_else(|| self.configured_remote_provider_hint())
        });
        (provider, model)
    }
}

impl App {
    /// Best-known current reasoning effort for the remote session. Falls back
    /// to the configured provider-family default when the server has not
    /// reported one yet, so pre-settle effort cycling starts from the value the
    /// session will actually use instead of assuming the maximum.
    pub(in crate::alphacode_tui::tui::app) fn remote_reasoning_effort_hint(
        &self,
    ) -> Option<String> {
        self.remote_requested_reasoning_effort
            .as_ref()
            .map(|(_, effort)| effort.clone())
            .or_else(|| self.remote_reasoning_effort.clone())
            .or_else(|| {
                let (provider, model) = self.remote_effort_identity();
                let provider = provider.unwrap_or_default().to_ascii_lowercase();
                let model = model.unwrap_or_default().to_ascii_lowercase();
                let cfg = &crate::config::config().provider;
                if provider.contains("anthropic")
                    || provider.contains("claude")
                    || model.starts_with("claude-")
                {
                    cfg.anthropic_reasoning_effort.clone()
                } else if provider.contains("openai")
                    || provider.contains("codex")
                    || model.starts_with("gpt-")
                {
                    cfg.openai_reasoning_effort.clone()
                } else {
                    None
                }
            })
    }
}

impl App {
    pub(super) fn remote_header_provider_model(&self) -> Option<String> {
        let effective_model = self.effective_remote_provider_model();

        self.remote_startup_phase
            .as_ref()
            .and_then(|phase| {
                let elapsed = self
                    .remote_startup_phase_started
                    .map(|started| started.elapsed())
                    .unwrap_or_default();

                // Routine bootstrap phases (connecting, then loading the
                // session history) should not repaint the header when we
                // already know which model this session runs: the pre-settle
                // flicker ("model -> loading session… -> model") reads as
                // instability. Keep showing the model and only surface the
                // phase label once it overstays its expected budget.
                match phase {
                    super::super::RemoteStartupPhase::Connecting if effective_model.is_some() => {
                        return effective_model.clone();
                    }
                    super::super::RemoteStartupPhase::LoadingSession
                        if effective_model.is_some() && elapsed < REMOTE_LOADING_HEADER_GRACE =>
                    {
                        return effective_model.clone();
                    }
                    _ => {}
                }

                let should_defer_header =
                    matches!(phase, super::super::RemoteStartupPhase::Connecting)
                        && elapsed < REMOTE_STARTUP_HEADER_DEBOUNCE;

                if should_defer_header {
                    None
                } else {
                    Some(phase.header_label_with_elapsed(elapsed))
                }
            })
            .or(effective_model)
            .or_else(|| {
                (self.remote_session_id.is_some() || self.connection_type.is_some())
                    .then(|| "connected".to_string())
            })
    }
}

impl App {
    pub(super) fn remote_header_provider_name(&self) -> Option<String> {
        let configured_provider_hint = self.configured_remote_provider_hint();
        self.remote_provider_name
            .clone()
            .or_else(|| {
                self.effective_remote_provider_model().and_then(|model| {
                    crate::provider::provider_for_model_with_hint(&model, None)
                        .or(configured_provider_hint.as_deref())
                        .map(str::to_string)
                })
            })
            .filter(|provider| !provider.trim().is_empty())
    }
}

impl App {
    pub(super) fn widget_route_info(&self, model: Option<&str>) -> WidgetRouteInfo {
        let uses_remote_widget_metadata = self.is_remote || self.is_replay_runtime();
        let remote_provider_name = if uses_remote_widget_metadata {
            self.remote_header_provider_name()
        } else {
            None
        };
        let provider_name = if uses_remote_widget_metadata {
            remote_provider_name.as_deref()
        } else {
            Some(self.provider.name())
        };

        let provider_from_hint = WidgetProviderKind::from_provider_key(provider_name);
        let provider = if provider_from_hint != WidgetProviderKind::Unknown {
            provider_from_hint
        } else {
            WidgetProviderKind::from_provider_key(
                model
                    .map(|model| crate::provider::resolve_model_capabilities(model, provider_name))
                    .and_then(|caps| caps.provider)
                    .as_deref(),
            )
        };

        WidgetRouteInfo {
            provider,
            is_remote: uses_remote_widget_metadata,
        }
    }
}

impl App {
    /// Resolve the active credential (OAuth vs API key) for a dual-auth
    /// provider (Anthropic / OpenAI). This is the one place billing identity is
    /// decided for the info widget, regardless of transport:
    ///
    /// * Remote sessions use [`App::remote_resolved_credential`], which the
    ///   server resolved authoritatively from its live credentials.
    /// * Local sessions prefer the provider's *explicitly pinned* credential
    ///   ([`Provider::active_explicit_credential`]) so the widget reflects the
    ///   credential the next request will actually use the instant the user
    ///   switches OAuth<->API (model picker, `/account`, header toggle). That
    ///   read is in-memory and cache-free, so it never lingers on a stale
    ///   [`AuthStatus`] snapshot (cached up to 60s) or a `ALPHACODE_RUNTIME_PROVIDER`
    ///   pin that drifted out of sync with the provider. When the provider is in
    ///   auto mode (no explicit pin) it falls back to
    ///   [`resolve_dual_credential_auth`] -- shared with the header tag and
    ///   model-switch line -- which is cheap (cached probe, no per-frame I/O).
    ///
    /// Returns `None` when neither transport can determine the credential (e.g.
    /// the server didn't report one, or no credentials are configured locally).
    pub(super) fn dual_credential_active(
        &self,
        route: WidgetRouteInfo,
        provider: crate::alphacode_provider_core::ActiveProvider,
    ) -> Option<crate::alphacode_base::auth::ActiveCredential> {
        if route.is_remote {
            if let Some(resolved) = self.remote_resolved_credential {
                return Some(resolved.into());
            }

            // Older history payloads and replay snapshots may not carry the
            // resolved credential, but an explicitly pinned route still tells
            // us whether this is subscription OAuth or metered API-key usage.
            // Never guess from the provider family alone: doing so made an
            // unresolved OpenAI API session render cached subscription limits.
            return self
                .session
                .route_api_method
                .as_deref()
                .and_then(crate::alphacode_provider_core::AuthRoute::parse)
                .filter(|auth_route| auth_route.active_provider() == provider)
                .map(|auth_route| auth_route.resolved_credential().into());
        }

        // Authoritative, cache-free answer from the live provider whenever the
        // user has explicitly pinned a credential. This reflects exactly what the
        // next request will use, so an explicit OAuth<->API switch is visible on
        // the very next frame. For local sessions the requested `provider` always
        // matches the live active provider (the widget route is derived from
        // `self.provider.name()`), and remote sessions returned above, so the
        // pin maps onto the right dual-auth provider. Explicit reads do no disk
        // I/O, so the common per-frame path stays cheap; auto mode returns `None`
        // here and falls through to the cached heuristic below.
        if let Some(resolved) = self.provider.active_explicit_credential() {
            return Some(resolved.into());
        }

        // Render path: use the non-blocking probe. `check_fast` blocks on a
        // cold/expired snapshot (~20-30ms of credential-file reads) directly on
        // the frame thread, which shows up as a periodic stall while typing.
        // `auth_status()` above already made this choice; these sibling
        // per-frame lookups must match it.
        let auth_status = crate::alphacode_base::auth::AuthStatus::check_fast_nonblocking();
        let runtime_provider = active_runtime_provider_key();
        crate::alphacode_base::auth::resolve_dual_credential_auth(
            provider,
            &auth_status,
            runtime_provider.as_deref(),
        )
        .map(|resolved| resolved.active)
    }
}

impl App {
    pub(super) fn widget_auth_method(
        &self,
        route: WidgetRouteInfo,
    ) -> crate::alphacode_tui::tui::info_widget::AuthMethod {
        use crate::alphacode_tui::auth::ActiveCredential;
        use crate::alphacode_tui::tui::info_widget::AuthMethod;

        match route.provider {
            WidgetProviderKind::Anthropic => {
                match self.dual_credential_active(
                    route,
                    crate::alphacode_provider_core::ActiveProvider::Claude,
                ) {
                    Some(ActiveCredential::OAuth) => AuthMethod::AnthropicOAuth,
                    Some(ActiveCredential::ApiKey) => AuthMethod::AnthropicApiKey,
                    None => AuthMethod::Unknown,
                }
            }
            WidgetProviderKind::OpenAI => {
                match self.dual_credential_active(
                    route,
                    crate::alphacode_provider_core::ActiveProvider::OpenAI,
                ) {
                    Some(ActiveCredential::OAuth) => AuthMethod::OpenAIOAuth,
                    Some(ActiveCredential::ApiKey) => AuthMethod::OpenAIApiKey,
                    None => AuthMethod::Unknown,
                }
            }
            // Providers below have no OAuth-vs-API-key ambiguity to resolve from
            // remote credentials; remote sessions render usage via
            // `widget_usage_info`'s `is_remote` handling, so report Unknown here
            // and let the local heuristics run only for local sessions.
            _ if route.is_remote => AuthMethod::Unknown,
            WidgetProviderKind::OpenCode => {
                crate::alphacode_tui::tui::info_widget::AuthMethod::OpenCodeApiKey
            }
            WidgetProviderKind::OpenRouter => {
                let runtime_provider = active_runtime_provider_key();
                let transport_state =
                    crate::provider::openrouter::OpenRouterTransportState::from_current_env(
                        runtime_provider.as_deref(),
                    );
                if transport_state.is_real_openrouter() {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::OpenRouterApiKey
                } else if transport_state.accrues_user_api_key_cost() {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::ApiKey
                } else {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
                }
            }
            WidgetProviderKind::CostBasedApiKey => {
                crate::alphacode_tui::tui::info_widget::AuthMethod::ApiKey
            }
            WidgetProviderKind::Copilot => {
                crate::alphacode_tui::tui::info_widget::AuthMethod::CopilotOAuth
            }
            WidgetProviderKind::Gemini => {
                // Per-frame: never block the render thread on a credential probe.
                let auth_status = crate::alphacode_base::auth::AuthStatus::check_fast_nonblocking();
                if auth_status.gemini == crate::alphacode_base::auth::AuthState::Available {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::GeminiOAuth
                } else {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
                }
            }
            WidgetProviderKind::Unknown => {
                crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
            }
        }
    }
}

impl App {
    pub(super) fn widget_usage_info(
        &self,
        route: WidgetRouteInfo,
        auth_method: crate::alphacode_tui::tui::info_widget::AuthMethod,
    ) -> Option<crate::alphacode_tui::tui::info_widget::UsageInfo> {
        let output_tps = if matches!(self.status, ProcessingStatus::Streaming) {
            self.compute_streaming_tps()
        } else {
            None
        };

        // On a resumed session, `token_accounting.total_*` is reset to 0 and the
        // prior usage lives in `remote_total_tokens` (restored from history). Add
        // them so the widget's "in + out" reflects the whole session, mirroring
        // the `/cache` stats path, rather than only tokens seen since resume.
        let (display_input_tokens, display_output_tokens) =
            if let Some((hist_in, hist_out)) = self.remote_total_tokens {
                (
                    hist_in.saturating_add(self.token_accounting.total_input_tokens),
                    hist_out.saturating_add(self.token_accounting.total_output_tokens),
                )
            } else {
                (
                    self.token_accounting.total_input_tokens,
                    self.token_accounting.total_output_tokens,
                )
            };

        let cost_based_usage = || crate::alphacode_tui::tui::info_widget::UsageInfo {
            provider: crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased,
            primary_limit_label: None,
            five_hour: 0.0,
            five_hour_resets_at: None,
            secondary_limit_label: None,
            seven_day: 0.0,
            seven_day_resets_at: None,
            spark: None,
            spark_resets_at: None,
            total_cost: self.cost.total_cost,
            input_tokens: display_input_tokens,
            output_tokens: display_output_tokens,
            cache_read_tokens: self.streaming.streaming_cache_read_tokens,
            cache_write_tokens: self.streaming.streaming_cache_creation_tokens,
            output_tps,
            available: true,
        };

        // Provider kinds left dark by the table below (custom OpenAI-compatible
        // profiles, remote dual-auth routes whose resolved auth_method is
        // Unknown, the free pool, Gemini) can still accrue real dollars for
        // this session or bill through the free-pool ledger. The session row
        // must show spend whenever spend exists instead of going dark, so
        // fall back to the accrued total (and the pool ledger for pool models)
        // before reporting "no usage".
        let fallback_for_dark_kind = || {
            if self.cost.total_cost > 0.0 {
                return Some(cost_based_usage());
            }
            use crate::alphacode_tui::tui::TuiState;
            let pool_model = <Self as TuiState>::provider_model(self);
            if crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(
                &pool_model,
            )
            .is_some()
            {
                let (pool_tokens, pool_cost) = crate::usage_ledger::graphrouter_pool_totals();
                if pool_tokens > 0 && pool_cost > 0.0 {
                    let mut pool_usage = cost_based_usage();
                    pool_usage.total_cost = pool_cost as f32;
                    return Some(pool_usage);
                }
            }
            None
        };

        match route.provider {
            WidgetProviderKind::Copilot => {
                Some(crate::alphacode_tui::tui::info_widget::UsageInfo {
                    provider: crate::alphacode_tui::tui::info_widget::UsageProvider::Copilot,
                    primary_limit_label: None,
                    five_hour: 0.0,
                    five_hour_resets_at: None,
                    secondary_limit_label: None,
                    seven_day: 0.0,
                    seven_day_resets_at: None,
                    spark: None,
                    spark_resets_at: None,
                    total_cost: 0.0,
                    input_tokens: display_input_tokens,
                    output_tokens: display_output_tokens,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    output_tps,
                    available: display_input_tokens > 0 || display_output_tokens > 0,
                })
            }
            WidgetProviderKind::Anthropic => {
                match auth_method {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::AnthropicApiKey => {
                        return Some(cost_based_usage());
                    }
                    crate::alphacode_tui::tui::info_widget::AuthMethod::AnthropicOAuth => {}
                    _ => return fallback_for_dark_kind(),
                }

                let usage = crate::usage::get_sync();
                Some(crate::alphacode_tui::tui::info_widget::UsageInfo {
                    provider: crate::alphacode_tui::tui::info_widget::UsageProvider::Anthropic,
                    primary_limit_label: Some("5-hour".to_string()),
                    five_hour: usage.five_hour,
                    five_hour_resets_at: usage.five_hour_resets_at.clone(),
                    secondary_limit_label: Some("Weekly".to_string()),
                    seven_day: usage.seven_day,
                    seven_day_resets_at: usage.seven_day_resets_at.clone(),
                    spark: None,
                    spark_resets_at: None,
                    total_cost: 0.0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    output_tps,
                    available: usage.fetched_at.is_some() && usage.last_error.is_none(),
                })
            }
            WidgetProviderKind::OpenAI => {
                match auth_method {
                    crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIApiKey => {
                        return Some(cost_based_usage());
                    }
                    crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIOAuth => {}
                    _ => return fallback_for_dark_kind(),
                }

                let openai_usage = crate::usage::get_openai_usage_sync();
                Some(crate::alphacode_tui::tui::info_widget::UsageInfo {
                    provider: crate::alphacode_tui::tui::info_widget::UsageProvider::OpenAI,
                    primary_limit_label: openai_usage
                        .five_hour
                        .as_ref()
                        .map(|window| window.name.trim_end_matches(" window").to_string()),
                    five_hour: openai_usage
                        .five_hour
                        .as_ref()
                        .map(|w| w.usage_ratio)
                        .unwrap_or(0.0),
                    five_hour_resets_at: openai_usage
                        .five_hour
                        .as_ref()
                        .and_then(|w| w.resets_at.clone()),
                    secondary_limit_label: openai_usage
                        .seven_day
                        .as_ref()
                        .map(|window| window.name.trim_end_matches(" window").to_string()),
                    seven_day: openai_usage
                        .seven_day
                        .as_ref()
                        .map(|w| w.usage_ratio)
                        .unwrap_or(0.0),
                    seven_day_resets_at: openai_usage
                        .seven_day
                        .as_ref()
                        .and_then(|w| w.resets_at.clone()),
                    spark: openai_usage.spark.as_ref().map(|w| w.usage_ratio),
                    spark_resets_at: openai_usage
                        .spark
                        .as_ref()
                        .and_then(|w| w.resets_at.clone()),
                    total_cost: 0.0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    output_tps,
                    available: openai_usage.has_limits(),
                })
            }
            WidgetProviderKind::Gemini => fallback_for_dark_kind(),
            WidgetProviderKind::OpenRouter => {
                if route.is_remote {
                    return Some(cost_based_usage());
                }

                let runtime_provider = active_runtime_provider_key();
                let transport_state =
                    crate::provider::openrouter::OpenRouterTransportState::from_current_env(
                        runtime_provider.as_deref(),
                    );
                if transport_state.accrues_user_api_key_cost() {
                    Some(cost_based_usage())
                } else {
                    fallback_for_dark_kind()
                }
            }
            WidgetProviderKind::OpenCode | WidgetProviderKind::CostBasedApiKey => {
                Some(cost_based_usage())
            }
            WidgetProviderKind::Unknown => fallback_for_dark_kind(),
        }
    }
}
