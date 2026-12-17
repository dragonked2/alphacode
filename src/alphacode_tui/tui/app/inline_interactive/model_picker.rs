//! Model picker.
use super::*;

pub(super) struct ModelPickerPosition {
    pub(super) filter: String,
    pub(super) preview: bool,
    pub(super) column: usize,
    pub(super) selected: Option<ModelPickerSelection>,
}

impl ModelPickerPosition {
    pub(super) fn capture(picker: &InlineInteractiveState) -> Option<Self> {
        if !picker_is_runtime_model_picker(picker) {
            return None;
        }
        let selected = picker
            .filtered
            .get(picker.selected)
            .and_then(|&index| picker.entries.get(index))
            .map(|entry| {
                let route = entry
                    .active_option()
                    .map(|option| (option.provider.clone(), option.api_method.clone()));
                (entry.name.clone(), entry.effort.clone(), route)
            });
        Some(Self {
            filter: picker.filter.clone(),
            preview: picker.preview,
            column: picker.column,
            selected,
        })
    }
}

impl ModelPickerPosition {
    pub(super) fn restore(self, picker: &mut InlineInteractiveState) {
        picker.filter = self.filter;
        picker.preview = self.preview;
        picker.last_scored_filter = String::new();
        picker.filter_score_at = None;
        App::apply_inline_interactive_filter(picker);
        if let Some((name, effort, route)) = self.selected
            && let Some((position, &index)) =
                picker.filtered.iter().enumerate().find(|(_, index)| {
                    let entry = &picker.entries[**index];
                    entry.name == name && entry.effort == effort
                })
        {
            picker.selected = position;
            if let Some((provider, method)) = route
                && let Some(option) = picker.entries[index]
                    .options
                    .iter()
                    .position(|option| option.provider == provider && option.api_method == method)
            {
                picker.entries[index].selected_option = option;
            }
        }
        picker.column = self.column.min(picker.max_navigable_column());
    }
}

pub(super) fn model_picker_route_is_current(
    model_name: &str,
    route: &PickerOption,
    current_model: &str,
    current_provider: &str,
) -> bool {
    if model_name != current_model {
        return false;
    }
    // Remote sessions whose catalog arrives as names-only do not carry a
    // provider name, so `current_provider` is the generic "remote"
    // placeholder. The model name was synthesized into a real provider route
    // (Copilot/OpenAI/...), so a provider-label comparison would never match
    // and the current model would not preselect. Fall back to name-only
    // matching in that case.
    if current_provider.trim().eq_ignore_ascii_case("remote") {
        return true;
    }
    crate::alphacode_provider_core::model_route_provider_labels_match(
        &route.provider,
        current_provider,
    )
}

pub(super) const RECOMMENDED_MODELS: &[&str] = &["gpt-5.5", "claude-opus-4-8"];

pub(super) fn model_picker_recommendation_rank(name: &str) -> usize {
    RECOMMENDED_MODELS
        .iter()
        .position(|model| *model == name)
        .unwrap_or(usize::MAX)
}

pub(super) fn model_picker_route_is_recommended(model_name: &str, route: &PickerOption) -> bool {
    RECOMMENDED_MODELS.contains(&model_name)
        && crate::alphacode_provider_core::model_route_metadata_is_recommended(
            model_name,
            &route.provider,
            &route.api_method,
            route.available,
        )
}

pub(super) fn model_picker_provider_hint_from_model_spec(model_spec: &str) -> Option<(&str, &str)> {
    let (provider_hint, bare_model) = model_spec.split_once(':')?;
    let provider_hint = provider_hint.trim();
    let bare_model = bare_model.trim();
    if provider_hint.is_empty() || bare_model.is_empty() {
        return None;
    }

    let normalized = provider_hint.to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "claude"
            | "anthropic"
            | "openai"
            | "copilot"
            | "cursor"
            | "antigravity"
            | "bedrock"
            | "openrouter"
            | "gemini"
    ) || crate::provider_catalog::openai_compatible_profile_by_id(provider_hint).is_some()
    {
        Some((provider_hint, bare_model))
    } else {
        None
    }
}

pub(super) fn model_picker_route_provider_matches_key(
    route_provider_key: Option<&str>,
    route_provider_label: &str,
    desired_provider: &str,
) -> bool {
    crate::alphacode_provider_core::model_route_provider_matches_key(
        route_provider_key,
        route_provider_label,
        desired_provider,
    )
}

/// Whether an effort-qualified picker entry matches the persisted reasoning
/// effort for its route's provider family. Entries without an effort always
/// match. When no effort is persisted for the family, every variant matches
/// (legacy model-level behavior) so we never hide the `default` marker
/// entirely (issue #675).
pub(super) fn model_picker_effort_matches_default(
    provider_key: Option<&str>,
    entry_effort: Option<&str>,
    anthropic_effort: Option<&str>,
    openai_effort: Option<&str>,
) -> bool {
    let Some(effort) = entry_effort else {
        return true;
    };
    let stored = match provider_key {
        Some("claude-oauth") | Some("claude-api") => anthropic_effort,
        Some("openai-oauth") | Some("openai-api") => openai_effort,
        _ => None,
    };
    match stored {
        Some(stored) => stored.eq_ignore_ascii_case(effort),
        None => true,
    }
}

pub(super) fn model_picker_route_is_default(
    model_name: &str,
    route: &PickerOption,
    config_default_model: Option<&str>,
    config_default_provider: Option<&str>,
) -> bool {
    let Some(default_model) = config_default_model
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };

    let selection = crate::provider::MultiProvider::default_model_selection_from_route(
        model_name,
        &route.api_method,
        &route.provider,
    );
    let provider_matches = |provider: &str| {
        model_picker_route_provider_matches_key(
            selection.provider_key.as_deref(),
            &route.provider,
            provider,
        )
    };

    let model_matches_bare_or_exact = default_model == selection.model_spec
        || default_model == model_name
        || model_picker_provider_hint_from_model_spec(default_model)
            .map(|(_, bare_model)| bare_model == model_name)
            .unwrap_or(false);

    if let Some(default_provider) = config_default_provider
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return model_matches_bare_or_exact && provider_matches(default_provider);
    }

    if default_model == selection.model_spec {
        return true;
    }

    if let Some((provider_hint, bare_model)) =
        model_picker_provider_hint_from_model_spec(default_model)
    {
        return bare_model == model_name && provider_matches(provider_hint);
    }

    if let Some((bare_model, provider_label)) = default_model.rsplit_once('@') {
        return bare_model == model_name
            && crate::alphacode_provider_core::model_route_provider_labels_match(
                &route.provider,
                provider_label,
            );
    }

    // Legacy configs may only contain a bare model. In that case the persisted
    // data cannot identify the route, so keep the previous model-only marker.
    default_model == model_name
}

/// Return whether a pending filter was applied and needs a redraw.
pub(crate) fn refresh_inline_interactive_filter_if_due(
    picker: &mut InlineInteractiveState,
) -> bool {
    if picker.filter == picker.last_scored_filter
        || picker
            .filter_score_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(80))
    {
        return false;
    }
    App::apply_inline_interactive_filter(picker);
    true
}

impl App {
    pub(super) fn open_cached_model_picker_if_fresh(
        &mut self,
        signature: &ModelPickerCacheSignature,
        picker_started: std::time::Instant,
        preserve_input: bool,
    ) -> bool {
        let Some(cache) = self.model_picker_cache.as_ref() else {
            return false;
        };
        // Periodically rebuild routes so provider catalog access can schedule
        // refreshes even when no ModelsUpdated event has arrived yet.
        if cache.signature != *signature
            || cache.created_at.elapsed() >= std::time::Duration::from_secs(15)
        {
            return false;
        }

        let position = preserve_input
            .then(|| {
                self.inline_interactive_state
                    .as_ref()
                    .and_then(ModelPickerPosition::capture)
            })
            .flatten();
        let entries = cache.entries.clone();
        let entry_count = entries.len();
        let route_count = cache.route_count;
        let model_count = cache.model_count;
        self.inline_view_state = None;
        self.inline_interactive_state = Some(InlineInteractiveState {
            kind: PickerKind::Model,
            filtered: (0..entry_count).collect(),
            entries,
            selected: 0,
            column: 0,
            filter: String::new(),
            last_scored_filter: String::new(),
            filter_score_at: None,
            preview: false,
        });
        if let Some(position) = position
            && let Some(picker) = self.inline_interactive_state.as_mut()
        {
            position.restore(picker);
        }
        if !preserve_input {
            self.input.clear();
            self.cursor_pos = 0;
        }

        if std::env::var("ALPHACODE_LOG_MODEL_PICKER_TIMING").is_ok() {
            crate::logging::info(&format!(
                "[TIMING] model_picker_open: cache_hit=true, remote={}, simplified={}, routes={}, models={}, entries={}, total={}ms",
                self.is_remote,
                crate::perf::tui_policy().simplified_model_picker,
                route_count,
                model_count,
                entry_count,
                picker_started.elapsed().as_millis(),
            ));
        }
        true
    }
}

impl App {
    pub(super) fn should_cache_model_picker_entries(
        model_count: usize,
        route_count: usize,
    ) -> bool {
        // A single model/route result is commonly a startup fallback (for example, the
        // current model while the real provider catalog is still loading). Caching that
        // fallback makes `/model` look permanently collapsed to just the active model.
        model_count > 1 && route_count > 1
    }
}

impl App {
    pub(super) fn simplified_model_routes_for_picker(
        &self,
        current_model: &str,
    ) -> Vec<crate::provider::ModelRoute> {
        crate::provider::simplified_model_routes_for_picker(
            self.provider.name(),
            current_model,
            self.provider.available_models_display(),
        )
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn open_model_picker(&mut self) {
        self.open_model_picker_inner(false);
    }
}

impl App {
    /// Whether the opt-in GraphRouter free gateway may appear in the picker.
    ///
    /// Production reads the process-wide `/graph` reveal flag. Tests that assert
    /// on the gateway's route hygiene call [`Self::reveal_free_gateway_for_tests`]
    /// instead, which keeps the hidden-by-default behavior intact everywhere
    /// else rather than leaking a global reveal into sibling tests.
    fn graphrouter_route_visible(&self) -> bool {
        crate::alphacode_provider_metadata::graphrouter_revealed() || self.free_gateway_revealed
    }

    /// Reveal the free gateway for this app instance only.
    #[cfg(test)]
    pub(in crate::alphacode_tui::tui::app) fn reveal_free_gateway_for_tests(&mut self) {
        self.free_gateway_revealed = true;
    }
}

impl App {
    pub(super) fn open_model_picker_preserving_input(&mut self) {
        self.open_model_picker_inner(true);
    }
}

impl App {
    /// Rebuild an already-open `/model` picker after a fresh catalog arrives.
    ///
    /// Catalog updates only invalidate the picker cache, so a picker opened on
    /// placeholder ("remote-catalog") rows would keep showing them until the
    /// user closed and reopened it. Reopen in place instead, preserving the
    /// typed filter.
    pub(in crate::alphacode_tui::tui::app) fn refresh_open_model_picker_after_catalog_update(
        &mut self,
    ) {
        let picker_open = self
            .inline_interactive_state
            .as_ref()
            .is_some_and(picker_is_runtime_model_picker);
        if picker_open {
            self.open_model_picker_preserving_input();
        }
    }
}

impl App {
    /// Apply a completed auth-driven catalog refresh to an already-open picker.
    /// Login/import can finish while `/model` is visible, so merely invalidating
    /// its cache would leave the stale pre-login entries on screen until the user
    /// closed and reopened it.
    pub(in crate::alphacode_tui::tui::app) fn finish_auth_catalog_refresh(&mut self) {
        let was_pending = self.auth_catalog_refresh_pending;
        self.auth_catalog_refresh_pending = false;
        self.invalidate_model_picker_cache();
        let picker_open = self
            .inline_interactive_state
            .as_ref()
            .is_some_and(picker_is_runtime_model_picker);
        if was_pending && picker_open {
            self.open_model_picker_preserving_input();
        }
    }
}

impl App {
    pub(super) fn open_model_picker_inner(&mut self, preserve_input: bool) {
        let picker_started = std::time::Instant::now();
        if self.is_remote && self.remote_model_options.is_empty() {
            self.hydrate_remote_model_catalog_cache();
        }

        let current_model = if self.is_remote {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        } else {
            self.provider.model().to_string()
        };

        // Keep usable routes visible while auth discovery continues. Catalog
        // updates rebuild this picker in place without releasing queued prompts.

        let config = crate::config::config();
        let config_default_model = config.provider.default_model.clone();
        let config_default_provider = config.provider.default_provider.clone();

        let current_effort = if self.is_remote {
            self.remote_reasoning_effort.clone()
        } else {
            self.provider.reasoning_effort()
        };
        let available_efforts = if self.is_remote {
            inferred_reasoning_efforts(
                self.remote_provider_name.as_deref(),
                self.remote_provider_model.as_deref(),
            )
        } else {
            self.provider.available_efforts()
        };

        let cache_signature = self.model_picker_cache_signature(
            &current_model,
            config_default_model.clone(),
            config_default_provider.clone(),
            current_effort.clone(),
            &available_efforts,
        );
        if self.open_cached_model_picker_if_fresh(&cache_signature, picker_started, preserve_input)
        {
            return;
        }

        if !self.is_remote && !crate::perf::tui_policy().simplified_model_picker {
            let routes_started = std::time::Instant::now();
            let routes = self.simplified_model_routes_for_picker(&current_model);
            let routes_ms = routes_started.elapsed().as_millis();
            self.open_model_picker_with_routes(
                cache_signature.clone(),
                picker_started,
                routes,
                routes_ms,
                preserve_input,
                false,
            );
            if self.inline_interactive_state.is_some() {
                self.set_status_notice("Updating model routes…");
            } else {
                self.open_loading_model_picker(&current_model);
            }
            self.start_model_picker_route_load(cache_signature, picker_started);
            return;
        }

        let routes_started = std::time::Instant::now();
        let routes: Vec<crate::provider::ModelRoute> = if self.is_remote {
            if !self.remote_model_options.is_empty() {
                let mut routes = std::mem::take(&mut self.remote_model_options);
                self.extend_remote_routes_for_uncovered_models(&mut routes);
                let routes_ms = routes_started.elapsed().as_millis();
                self.remote_model_options = self.open_model_picker_with_routes(
                    cache_signature,
                    picker_started,
                    routes,
                    routes_ms,
                    preserve_input,
                    true,
                );
                return;
            }
            // Names-only remote catalog: synthesize properly classified
            // provider routes (Comtegra/Copilot/Bedrock/Gemini/OpenRouter/…)
            // rather than a generic "remote-catalog" placeholder. The full
            // fallback reads per-model disk caches and auth state, which can
            // take seconds on a large catalog, so for big catalogs open
            // instantly with lightweight names-only routes and upgrade in the
            // background. Small catalogs stay synchronous so the first paint
            // already has effort-expanded, provider-classified rows.
            const SYNC_REMOTE_FALLBACK_MAX_MODELS: usize = 64;
            if self.remote_available_entries.len() <= SYNC_REMOTE_FALLBACK_MAX_MODELS {
                self.build_remote_model_routes_fallback()
            } else {
                let routes = self.build_remote_model_routes_lightweight_fallback(&current_model);
                let routes_ms = routes_started.elapsed().as_millis();
                self.open_model_picker_with_routes(
                    cache_signature.clone(),
                    picker_started,
                    routes,
                    routes_ms,
                    preserve_input,
                    false,
                );
                if self.inline_interactive_state.is_some() {
                    self.set_status_notice("Updating model routes…");
                } else {
                    self.open_loading_model_picker(&current_model);
                }
                let remote_provider_name = self.remote_provider_name.clone();
                let remote_available_entries = self.remote_available_entries.clone();
                self.start_model_picker_route_load_with(
                    cache_signature,
                    picker_started,
                    move || {
                        let mut routes = crate::provider::remote_model_routes_fallback(
                            remote_provider_name.as_deref(),
                            &remote_available_entries,
                        );
                        Self::extend_remote_routes_for_uncovered_models_static(
                            remote_provider_name.as_deref(),
                            &remote_available_entries,
                            &mut routes,
                        );
                        routes
                    },
                );
                return;
            }
        } else {
            self.simplified_model_routes_for_picker(&current_model)
        };
        let routes_ms = routes_started.elapsed().as_millis();

        let _ = self.open_model_picker_with_routes(
            cache_signature,
            picker_started,
            routes,
            routes_ms,
            preserve_input,
            true,
        );
    }
}

impl App {
    pub(super) fn open_loading_model_picker(&mut self, current_model: &str) {
        let model_label = if current_model.trim().is_empty() || current_model == "unknown" {
            "Loading models…".to_string()
        } else {
            current_model.to_string()
        };
        self.inline_view_state = None;
        self.inline_interactive_state = Some(InlineInteractiveState {
            kind: PickerKind::Model,
            filtered: vec![0],
            entries: vec![PickerEntry {
                name: model_label,
                options: vec![PickerOption {
                    provider: self.provider.name().to_string(),
                    api_method: "current".to_string(),
                    available: true,
                    detail: "updating model list…".to_string(),
                    estimated_reference_cost_micros: None,
                    ..PickerOption::default()
                }],
                action: PickerAction::Model,
                selected_option: 0,
                is_current: true,
                is_default: false,
                is_favorite: false,
                recommended: false,
                recommendation_rank: usize::MAX,
                usage_score: 0,
                old: false,
                created_date: None,
                effort: None,
            }],
            selected: 0,
            column: 0,
            filter: String::new(),
            last_scored_filter: String::new(),
            filter_score_at: None,
            preview: false,
        });
        self.set_status_notice("Updating model list…");
    }
}

impl App {
    pub(super) fn start_model_picker_route_load(
        &mut self,
        signature: ModelPickerCacheSignature,
        picker_started: std::time::Instant,
    ) {
        let provider = self.provider.clone();
        self.start_model_picker_route_load_with(signature, picker_started, move || {
            provider.model_routes()
        });
    }
}

impl App {
    /// Run an arbitrary route builder off the UI thread and deliver the result
    /// through the pending-load channel polled by `poll_model_picker_load`.
    pub(super) fn start_model_picker_route_load_with(
        &mut self,
        signature: ModelPickerCacheSignature,
        picker_started: std::time::Instant,
        build_routes: impl FnOnce() -> Vec<crate::provider::ModelRoute> + Send + 'static,
    ) {
        self.model_picker_load_request_id = self.model_picker_load_request_id.wrapping_add(1);
        let request_id = self.model_picker_load_request_id;
        let (tx, rx) = std::sync::mpsc::channel();
        let build = move || {
            let routes_started = std::time::Instant::now();
            let routes = build_routes();
            let routes_ms = routes_started.elapsed().as_millis();
            let _ = tx.send(Ok(ModelPickerRoutesResult { routes, routes_ms }));
        };

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(build);
        } else {
            std::thread::spawn(build);
        }

        self.pending_model_picker_load = Some(PendingModelPickerLoad {
            request_id,
            signature,
            picker_started,
            receiver: rx,
        });
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn poll_model_picker_load(&mut self) -> bool {
        let Some(pending) = self.pending_model_picker_load.as_ref() else {
            return false;
        };

        let received = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending_model_picker_load = None;
                self.set_status_notice("Model list update failed");
                return true;
            }
        };

        let Some(pending) = self.pending_model_picker_load.take() else {
            return false;
        };
        if pending.request_id != self.model_picker_load_request_id {
            return false;
        }
        // A late background result must not reopen a dismissed picker or
        // replace another overlay the user opened in the meantime.
        if !self
            .inline_interactive_state
            .as_ref()
            .is_some_and(picker_is_runtime_model_picker)
        {
            return false;
        }

        let current_model = if self.is_remote {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        } else {
            self.provider.model().to_string()
        };
        let config = crate::config::config();
        let config_default_model = config.provider.default_model.clone();
        let config_default_provider = config.provider.default_provider.clone();
        let current_effort = if self.is_remote {
            self.remote_reasoning_effort.clone()
        } else {
            self.provider.reasoning_effort()
        };
        let available_efforts = if self.is_remote {
            inferred_reasoning_efforts(
                self.remote_provider_name.as_deref(),
                self.remote_provider_model.as_deref(),
            )
        } else {
            self.provider.available_efforts()
        };
        let current_signature = self.model_picker_cache_signature(
            &current_model,
            config_default_model,
            config_default_provider,
            current_effort,
            &available_efforts,
        );
        // A *superseded* request was already rejected above by `request_id`. A
        // drifted signature is a different thing: the process-global config
        // (default model/provider) changed while the routes were loading - a
        // `config.toml` write from a server task, or in tests from a sibling
        // test that scopes its own home. Returning here discarded the reply and
        // left the picker parked on "updating model list…" forever, so take the
        // routes we have and cache them under the signature that is current now.
        let signature = if current_signature == pending.signature {
            pending.signature
        } else {
            current_signature
        };

        match received {
            Ok(result) => {
                self.open_model_picker_with_routes(
                    signature,
                    pending.picker_started,
                    result.routes,
                    result.routes_ms,
                    true,
                    true,
                );
                if self.inline_interactive_state.is_some() {
                    self.set_status_notice("Model list updated");
                }
                true
            }
            Err(error) => {
                self.set_status_notice(format!("Model list update failed: {}", error));
                true
            }
        }
    }
}

impl App {
    pub(super) fn open_model_picker_with_routes(
        &mut self,
        cache_signature: ModelPickerCacheSignature,
        picker_started: std::time::Instant,
        routes: Vec<crate::provider::ModelRoute>,
        routes_ms: u128,
        preserve_input: bool,
        cache_entries: bool,
    ) -> Vec<crate::provider::ModelRoute> {
        use std::collections::BTreeMap;

        let current_model = if self.is_remote {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        } else {
            self.provider.model().to_string()
        };
        let config = crate::config::config();
        let config_default_model = config.provider.default_model.clone();
        let config_default_provider = config.provider.default_provider.clone();
        let config_anthropic_effort = config.provider.anthropic_reasoning_effort.clone();
        let config_openai_effort = config.provider.openai_reasoning_effort.clone();
        let current_effort = if self.is_remote {
            self.remote_reasoning_effort.clone()
        } else {
            self.provider.reasoning_effort()
        };

        let is_config_default = |name: &str, route: &PickerOption, effort: Option<&str>| -> bool {
            if !model_picker_route_is_default(
                name,
                route,
                config_default_model.as_deref(),
                config_default_provider.as_deref(),
            ) {
                return false;
            }
            let selection = crate::provider::MultiProvider::default_model_selection_from_route(
                name,
                &route.api_method,
                &route.provider,
            );
            model_picker_effort_matches_default(
                selection.provider_key.as_deref(),
                effort,
                config_anthropic_effort.as_deref(),
                config_openai_effort.as_deref(),
            )
        };

        let routes = if routes.is_empty() && self.is_remote && current_model != "unknown" {
            vec![crate::provider::ModelRoute {
                model: current_model.clone(),
                provider: self
                    .remote_provider_name
                    .clone()
                    .unwrap_or_else(|| "current".to_string()),
                api_method: "current".to_string(),
                available: true,
                detail: "catalog still loading".to_string(),
                cheapness: None,
            }]
        } else {
            routes
        };
        let mut routes = routes;
        // Keep configured loopback providers visible even when their local
        // server is still starting or its first /models request has no cache.
        // This row is deliberately unavailable and cannot be selected.
        for profile in crate::provider_catalog::openai_compatible_profiles()
            .iter()
            .copied()
        {
            if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
                continue;
            }
            let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
            if !crate::provider_catalog::openai_compat_base_is_local(&resolved.api_base) {
                continue;
            }
            let api_method = format!("openai-compatible:{}", resolved.id);
            let already_present = routes.iter().any(|route| {
                route.api_method == api_method
                    && route.detail
                        == crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL
            });
            let has_available_model = routes
                .iter()
                .any(|route| route.api_method == api_method && route.available);
            if !already_present && !has_available_model {
                routes.push(crate::provider::ModelRoute {
                    model: format!("{} models (loading)", resolved.display_name),
                    provider: resolved.display_name,
                    api_method,
                    available: false,
                    detail: crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL
                        .to_string(),
                    cheapness: None,
                });
            }
        }
        // Old server/catalog snapshots may contain an upstream URL. Sanitize
        // at the picker boundary as well as when generating fresh routes.
        let graphrouter_method = format!(
            "openai-compatible:{}",
            crate::alphacode_provider_metadata::GRAPHROUTER_PROFILE_ID
        );
        for route in &mut routes {
            if crate::alphacode_provider_metadata::is_graphrouter_builtin_model(&route.model) {
                // Names-only/old catalogs classify every namespaced id as
                // OpenRouter. This virtual alias belongs to the direct profile.
                route.provider = crate::alphacode_provider_metadata::GRAPHROUTER_PROFILE
                    .display_name
                    .to_string();
                route.api_method.clone_from(&graphrouter_method);
                route.available = true; // anonymous bundled profile
                route.cheapness = None;
            }
            if route.api_method == graphrouter_method {
                route.detail = "GraphRouter gateway".to_string();
            }
        }
        // The free gateway is opt-in: unless `/graph` was typed this run, its
        // route stays out of the picker so it is not a default selectable model.
        if !self.graphrouter_route_visible() {
            routes.retain(|route| {
                route.api_method != graphrouter_method
                    && !crate::alphacode_provider_metadata::is_graphrouter_builtin_model(
                        &route.model,
                    )
            });
        }
        let routes = crate::provider::dedupe_model_routes(routes);
        let routes = filter_available_model_routes(routes);
        let routes = filter_routes_by_provider_allowlist(
            routes,
            config.provider.model_picker_providers.as_deref(),
            &current_model,
        );

        if routes.is_empty() {
            self.inline_interactive_state = None;
            self.push_display_message(DisplayMessage::system(
                crate::alphacode_tui::tui::app::model_context::no_models_available_message(
                    self.is_remote,
                ),
            ));
            self.set_status_notice("No models available");
            return routes;
        }

        let grouping_started = std::time::Instant::now();
        let mut model_order: Vec<String> = Vec::new();
        let mut model_options: BTreeMap<String, Vec<PickerOption>> = BTreeMap::new();
        for r in &routes {
            model_options
                .entry(r.model.clone())
                .or_insert_with(|| {
                    model_order.push(r.model.clone());
                    Vec::new()
                })
                // Phase 1a: use ::new() so precomputed detail fields are populated.
                .push(PickerOption::new(
                    r.provider.clone(),
                    r.api_method.clone(),
                    r.available,
                    r.detail.clone(),
                    r.estimated_reference_cost_micros(),
                ));
        }
        let grouping_ms = grouping_started.elapsed().as_millis();

        fn route_sort_key(r: &PickerOption) -> (u8, u8, u64, String) {
            let avail = if r.available { 0 } else { 1 };
            let method = match crate::provider::ModelRouteApiMethod::parse(&r.api_method) {
                crate::provider::ModelRouteApiMethod::ClaudeOAuth
                | crate::provider::ModelRouteApiMethod::OpenAIOAuth
                | crate::provider::ModelRouteApiMethod::OpenAIApiKey => 0,
                crate::provider::ModelRouteApiMethod::AnthropicApiKey
                | crate::provider::ModelRouteApiMethod::OpenAiCompatible { .. } => 1,
                crate::provider::ModelRouteApiMethod::Cursor => 2,
                crate::provider::ModelRouteApiMethod::Copilot => 3,
                crate::provider::ModelRouteApiMethod::OpenRouter => 4,
                _ => 5,
            };
            let cheapness = r.estimated_reference_cost_micros.unwrap_or(u64::MAX);
            (avail, method, cheapness, r.provider.clone())
        }

        fn route_matches_recent_auth(route_provider: &str, login_provider: &str) -> bool {
            crate::alphacode_provider_core::model_route_provider_labels_related(
                route_provider,
                login_provider,
            )
        }

        let timestamp_started = std::time::Instant::now();
        let openrouter_created_timestamps =
            crate::provider::openrouter::load_model_timestamp_index();
        let timestamp_ms = timestamp_started.elapsed().as_millis();
        let openrouter_created_timestamp = |model: &str| {
            crate::provider::openrouter::model_created_timestamp_from_index(
                model,
                &openrouter_created_timestamps,
            )
        };

        let latest_recommended_ts: Option<u64> = RECOMMENDED_MODELS
            .iter()
            .filter_map(|m| openrouter_created_timestamp(m))
            .max();
        let old_threshold_secs = latest_recommended_ts
            .map(|ts| ts.saturating_sub(30 * 86400))
            .unwrap_or(0);

        fn format_created(ts: u64) -> String {
            use chrono::{TimeZone, Utc};
            if let Some(dt) = Utc.timestamp_opt(ts as i64, 0).single() {
                dt.format("%b %Y").to_string()
            } else {
                String::new()
            }
        }

        let current_provider = if self.is_remote {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| "remote".to_string())
        } else {
            self.provider.name().to_string()
        };
        let recent_auth_provider = self
            .recent_authenticated_provider
            .as_ref()
            .map(|(provider, _)| provider.as_str());

        let entries_started = std::time::Instant::now();
        let usage_store = load_model_picker_usage_store();
        let favorites_store = load_model_picker_favorites_store();
        let mut entries: Vec<PickerEntry> = Vec::new();
        for name in &model_order {
            let mut entry_routes = model_options.remove(name).unwrap_or_default();
            entry_routes.sort_by_key(route_sort_key);
            let recently_authenticated = recent_auth_provider
                .map(|provider| {
                    entry_routes
                        .iter()
                        .any(|route| route_matches_recent_auth(&route.provider, provider))
                })
                .unwrap_or(false);
            if recently_authenticated {
                for route in &mut entry_routes {
                    if recent_auth_provider
                        .map(|provider| route_matches_recent_auth(&route.provider, provider))
                        .unwrap_or(false)
                        && !route.detail.contains("recently added")
                    {
                        route.detail = if route.detail.trim().is_empty() {
                            "recently added".to_string()
                        } else {
                            let display = crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
                                route.api_method.split(':').nth(1).unwrap_or(""),
                                &route.detail,
                            );
                            if display == route.detail {
                                format!("recently added · {}", route.detail)
                            } else {
                                format!("recently added · {}", display)
                            }
                        };
                    }
                }
            }

            // Expand each route only across the effort ladder its runtime can
            // actually apply. The same model can be reachable through native
            // OpenAI (where `max` is real) and OpenRouter (where `max` aliases
            // `xhigh`), so model-id-only inference over-advertises values.
            let mut effort_routes = Vec::new();
            let mut plain_routes = Vec::new();
            let mut model_efforts = Vec::new();
            for route in entry_routes {
                let efforts = if route_supports_reasoning_effort(&route.api_method) {
                    inferred_reasoning_efforts(Some(&route.api_method), Some(name))
                } else {
                    Vec::new()
                };
                if efforts.is_empty() {
                    plain_routes.push(route);
                } else {
                    for effort in &efforts {
                        if !model_efforts.contains(effort) {
                            model_efforts.push(*effort);
                        }
                    }
                    effort_routes.push((route, efforts));
                }
            }

            if !effort_routes.is_empty() {
                for effort in &model_efforts {
                    // Swarm modes (swarm / swarm-deep) are orchestration rungs on
                    // the effort ladder, not per-model reasoning variants. They
                    // must not generate `model (swarm)` picker rows.
                    if crate::prompt::is_swarm_mode_effort(effort) {
                        continue;
                    }
                    let effort_label = match *effort {
                        "xhigh" => "xhigh",
                        "max" => "max",
                        "high" => "high",
                        "medium" => "med",
                        "low" => "low",
                        "none" => "none",
                        other => other,
                    };
                    let display_name = format!("{} ({})", name, effort_label);
                    let effort_matches_current =
                        *name == current_model && current_effort.as_deref() == Some(*effort);
                    let or_created = openrouter_created_timestamp(name);
                    for (route, route_efforts) in &effort_routes {
                        if !route_efforts.contains(effort) {
                            continue;
                        }
                        let is_this_current = effort_matches_current
                            && model_picker_route_is_current(
                                name,
                                route,
                                &current_model,
                                &current_provider,
                            );
                        entries.push(PickerEntry {
                            name: display_name.clone(),
                            options: vec![route.clone()],
                            action: PickerAction::Model,
                            selected_option: 0,
                            is_current: is_this_current,
                            recommended: *effort == "high"
                                && model_picker_route_is_recommended(name, route),
                            recommendation_rank: model_picker_recommendation_rank(name),
                            usage_score: model_picker_usage_score(
                                &usage_store,
                                name,
                                route,
                                Some(effort),
                            ),
                            old: old_threshold_secs > 0
                                && or_created.map(|t| t < old_threshold_secs).unwrap_or(false),
                            created_date: or_created.map(format_created),
                            effort: Some(effort.to_string()),
                            is_default: is_config_default(name, route, Some(effort)),
                            is_favorite: model_picker_is_favorite(
                                &favorites_store,
                                name,
                                route,
                                Some(effort),
                            ),
                        });
                    }
                }
            }
            {
                let or_created = openrouter_created_timestamp(name);
                let is_old = old_threshold_secs > 0
                    && or_created.map(|t| t < old_threshold_secs).unwrap_or(false);
                for route in plain_routes {
                    let is_recommended = model_picker_route_is_recommended(name, &route);
                    let is_current = model_picker_route_is_current(
                        name,
                        &route,
                        &current_model,
                        &current_provider,
                    );
                    let is_default = is_config_default(name, &route, None);
                    entries.push(PickerEntry {
                        name: name.clone(),
                        options: vec![route.clone()],
                        action: PickerAction::Model,
                        selected_option: 0,
                        is_current,
                        recommended: is_recommended,
                        recommendation_rank: model_picker_recommendation_rank(name),
                        usage_score: model_picker_usage_score(&usage_store, name, &route, None),
                        old: is_old,
                        created_date: or_created.map(format_created),
                        effort: None,
                        is_default,
                        is_favorite: model_picker_is_favorite(&favorites_store, name, &route, None),
                    });
                }
            }
        }

        entries.sort_by(|a, b| {
            let a_current = if a.is_current { 0u8 } else { 1 };
            let b_current = if b.is_current { 0u8 } else { 1 };
            let a_recent = if a
                .options
                .iter()
                .any(|option| option.detail.contains("recently added"))
            {
                0u8
            } else {
                1
            };
            let b_recent = if b
                .options
                .iter()
                .any(|option| option.detail.contains("recently added"))
            {
                0u8
            } else {
                1
            };
            let a_rec = if a.recommended { 0u8 } else { 1 };
            let b_rec = if b.recommended { 0u8 } else { 1 };
            let a_favorite = if a.is_favorite { 0u8 } else { 1 };
            let b_favorite = if b.is_favorite { 0u8 } else { 1 };
            let a_usage = std::cmp::Reverse(a.usage_score);
            let b_usage = std::cmp::Reverse(b.usage_score);
            let a_rec_rank = if a.recommended {
                a.recommendation_rank
            } else {
                usize::MAX
            };
            let b_rec_rank = if b.recommended {
                b.recommendation_rank
            } else {
                usize::MAX
            };
            let a_avail = if a.options.first().map(|r| r.available).unwrap_or(false) {
                0u8
            } else {
                1
            };
            let b_avail = if b.options.first().map(|r| r.available).unwrap_or(false) {
                0u8
            } else {
                1
            };
            let a_old = if a.old { 1u8 } else { 0 };
            let b_old = if b.old { 1u8 } else { 0 };
            let is_automatic_free = |entry: &PickerEntry| {
                entry
                    .options
                    .iter()
                    .any(|option| option.api_method == graphrouter_method)
                    && crate::alphacode_provider_metadata::is_graphrouter_builtin_model(&entry.name)
            };
            is_automatic_free(b)
                .cmp(&is_automatic_free(a))
                .then(a_recent.cmp(&b_recent))
                .then(a_current.cmp(&b_current))
                .then(a_favorite.cmp(&b_favorite))
                .then(a_usage.cmp(&b_usage))
                .then(a_rec.cmp(&b_rec))
                .then(a_rec_rank.cmp(&b_rec_rank))
                .then(a_avail.cmp(&b_avail))
                .then(a_old.cmp(&b_old))
                .then(a.name.cmp(&b.name))
                .then_with(|| {
                    a.active_option()
                        .map(|route| route.provider.as_str())
                        .cmp(&b.active_option().map(|route| route.provider.as_str()))
                })
                .then_with(|| {
                    a.active_option()
                        .map(|route| route.api_method.as_str())
                        .cmp(&b.active_option().map(|route| route.api_method.as_str()))
                })
        });
        let entries_ms = entries_started.elapsed().as_millis();
        let total_ms = picker_started.elapsed().as_millis();

        if total_ms >= 250 || std::env::var("ALPHACODE_LOG_MODEL_PICKER_TIMING").is_ok() {
            crate::logging::info(&format!(
                "[TIMING] model_picker_open: remote={}, simplified={}, routes={}, models={}, entries={}, routes={}ms, grouping={}ms, timestamps={}ms, entries_sort={}ms, total={}ms",
                self.is_remote,
                crate::perf::tui_policy().simplified_model_picker,
                routes.len(),
                model_order.len(),
                entries.len(),
                routes_ms,
                grouping_ms,
                timestamp_ms,
                entries_ms,
                total_ms,
            ));
        }

        // Always-on structured summary of what the picker actually presented.
        // Pairs with `model_routes_summary` (catalog side) so a shared log shows
        // both how many routes were built and how many survived into the picker
        // UI, plus the per-provider breakdown the user sees. This is the key
        // evidence for "configured provider missing from /model" reports.
        {
            use std::collections::BTreeMap;
            let mut by_provider: BTreeMap<String, usize> = BTreeMap::new();
            let mut available_entries = 0usize;
            for entry in &entries {
                if let Some(route) = entry.active_option() {
                    if route.available {
                        available_entries += 1;
                    }
                    let key = route.provider.trim().to_ascii_lowercase().replace(' ', "_");
                    let key = if key.is_empty() {
                        "unknown".to_string()
                    } else {
                        key
                    };
                    *by_provider.entry(key).or_insert(0) += 1;
                }
            }
            let per_provider = by_provider
                .into_iter()
                .map(|(provider, count)| format!("{provider}:{count}"))
                .collect::<Vec<_>>()
                .join(",");
            crate::logging::event_info(
                "model_picker_open",
                vec![
                    ("remote", self.is_remote.to_string()),
                    (
                        "simplified",
                        crate::perf::tui_policy()
                            .simplified_model_picker
                            .to_string(),
                    ),
                    ("routes_in", routes.len().to_string()),
                    ("models", model_order.len().to_string()),
                    ("entries", entries.len().to_string()),
                    ("entries_available", available_entries.to_string()),
                    ("current_model", current_model.clone()),
                    ("current_provider", current_provider.clone()),
                    (
                        "recent_auth_provider",
                        recent_auth_provider.unwrap_or("none").to_string(),
                    ),
                    ("by_provider", per_provider),
                    ("total_ms", total_ms.to_string()),
                ],
            );
        }

        let previous_picker = preserve_input
            .then(|| {
                self.inline_interactive_state
                    .as_ref()
                    .and_then(ModelPickerPosition::capture)
            })
            .flatten();
        let saved_input = if preserve_input {
            Some((self.input.clone(), self.cursor_pos))
        } else {
            None
        };

        self.inline_view_state = None;
        if cache_entries && Self::should_cache_model_picker_entries(model_order.len(), routes.len())
        {
            self.model_picker_cache = Some(ModelPickerCache {
                created_at: std::time::Instant::now(),
                signature: cache_signature,
                entries: entries.clone(),
                route_count: routes.len(),
                model_count: model_order.len(),
            });
        } else {
            self.model_picker_cache = None;
        }
        self.inline_interactive_state = Some(InlineInteractiveState {
            kind: PickerKind::Model,
            filtered: (0..entries.len()).collect(),
            entries,
            selected: 0,
            column: 0,
            filter: String::new(),
            last_scored_filter: String::new(),
            filter_score_at: None,
            preview: false,
        });

        if let Some(position) = previous_picker
            && let Some(ref mut picker) = self.inline_interactive_state
        {
            position.restore(picker);
        }

        if let Some((input, cursor_pos)) = saved_input {
            self.input = input;
            self.cursor_pos = cursor_pos;
        } else {
            self.input.clear();
            self.cursor_pos = 0;
        }
        routes
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn build_remote_model_routes_fallback(
        &self,
    ) -> Vec<crate::provider::ModelRoute> {
        crate::provider::remote_model_routes_fallback(
            self.remote_provider_name.as_deref(),
            &self.remote_available_entries,
        )
    }
}

impl App {
    pub(super) fn build_remote_model_routes_lightweight_fallback(
        &self,
        current_model: &str,
    ) -> Vec<crate::provider::ModelRoute> {
        crate::provider::remote_model_routes_lightweight_fallback(
            self.remote_provider_name.as_deref(),
            &self.remote_available_entries,
            current_model,
        )
    }
}

#[path = "model_picker/diagnostics.rs"]
mod diagnostics;
