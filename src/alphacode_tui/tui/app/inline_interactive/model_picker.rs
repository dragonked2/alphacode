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

/// How old signature-valid cached picker entries may be before opening the
/// picker also kicks a background rebuild (stale-while-revalidate).
///
/// Freshness is primarily event-driven: catalog/auth/selection changes
/// invalidate the cache or change its signature, and the provider catalog
/// sweeper owns refresh scheduling. This age is only a backstop, aligned
/// with the provider route memo's TTL: rebuilding sooner would re-derive
/// entries from the same memoized routes, so the previous 15s cap paid a
/// synchronous simplified rebuild plus a full background rebuild on the
/// first `/model` open of every 15s window for no fresher list.
const MODEL_PICKER_CACHE_REFRESH_AFTER_SECS: u64 = 300;

impl App {
    /// Serve cached entries immediately and revalidate in the background.
    ///
    /// Signature-valid entries are served however old, revalidating once
    /// they pass the refresh age. Signature-*stale* entries (catalog
    /// revision bumped, current model/effort/default changed, remote route
    /// markers moved) are also served, with an immediate background
    /// refresh: the list content is the same catalog modulo markers, and
    /// the alternative — rebuilding routes and entries synchronously on
    /// the input thread — is the multi-second `/model` freeze. Only a
    /// session-kind change (remote vs local, simplified policy flip) makes
    /// the cached list the wrong catalog entirely. The completed load
    /// replaces the picker in place (preserving filter and selection), so
    /// a repeat open never waits on catalog or entry construction.
    /// Returns false only when there is no usable cache.
    pub(super) fn open_cached_model_picker(
        &mut self,
        signature: &ModelPickerCacheSignature,
        picker_started: std::time::Instant,
        preserve_input: bool,
    ) -> bool {
        let Some(cache) = self.model_picker_cache.as_ref() else {
            return false;
        };
        if cache.entries.is_empty()
            || cache.signature.is_remote != signature.is_remote
            || cache.signature.simplified_model_picker != signature.simplified_model_picker
        {
            return false;
        }
        let signature_stale = cache.signature != *signature;
        let refresh_due = (signature_stale
            || cache.created_at.elapsed()
                >= std::time::Duration::from_secs(MODEL_PICKER_CACHE_REFRESH_AFTER_SECS))
            && self.pending_model_picker_load.is_none();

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
                "[TIMING] model_picker_open: cache_hit=true, refresh_due={}, remote={}, simplified={}, routes={}, models={}, entries={}, total={}ms",
                refresh_due,
                self.is_remote,
                crate::perf::tui_policy().simplified_model_picker,
                route_count,
                model_count,
                entry_count,
                picker_started.elapsed().as_millis(),
            ));
        }
        if refresh_due {
            self.start_model_picker_cache_refresh(signature.clone(), picker_started);
            if self.pending_model_picker_load.is_some() {
                self.set_status_notice("Updating model routes\u{2026}");
            }
        }
        true
    }

    /// Background route load for a stale-but-served picker cache or a cold
    /// open painting its loading placeholder. Uses the same route source
    /// the synchronous open would have used for this session kind, so the
    /// filled list matches a cold open's list. Every branch runs on the
    /// loader thread: route building reads credential files, per-model
    /// disk caches, and (locally) can wait on the provider catalog build
    /// lock, none of which may stall the input thread.
    fn start_model_picker_cache_refresh(
        &mut self,
        signature: ModelPickerCacheSignature,
        picker_started: std::time::Instant,
    ) {
        if self.is_remote {
            let remote_provider_name = self.remote_provider_name.clone();
            let remote_available_entries = self.remote_available_entries.clone();
            let mut routes = self.remote_model_options.clone();
            self.start_model_picker_route_load_with(signature, picker_started, move || {
                let mut available = remote_available_entries;
                if routes.is_empty() && available.is_empty() {
                    // No catalog from the server yet: hydrate from the
                    // persisted snapshot here instead of reading and
                    // validating it on the input thread during open.
                    if let Some(snapshot) = Self::load_remote_model_catalog_cache_snapshot() {
                        available = snapshot.available_models;
                        routes = snapshot.model_routes;
                    }
                }
                if routes.is_empty() && !available.is_empty() {
                    routes = crate::provider::remote_model_routes_fallback(
                        remote_provider_name.as_deref(),
                        &available,
                    );
                }
                Self::extend_remote_routes_for_uncovered_models_static(
                    remote_provider_name.as_deref(),
                    &available,
                    &mut routes,
                );
                routes
            });
            return;
        }
        if crate::perf::tui_policy().simplified_model_picker {
            let provider = self.provider.clone();
            let current_model = signature.current_model.clone();
            self.start_model_picker_route_load_with(signature, picker_started, move || {
                crate::provider::simplified_model_routes_for_picker(
                    provider.name(),
                    &current_model,
                    provider.available_models_display(),
                )
            });
            return;
        }
        self.start_model_picker_route_load(signature, picker_started);
    }

    /// Patch the cached entries' favorite flag after an in-picker toggle.
    ///
    /// The open picker already shows the new flag; invalidating the whole
    /// cache for it forced the next open through a full rebuild. The flag
    /// is keyed by exactly this entry identity, so patching it keeps the
    /// cache identical to a rebuild.
    pub(super) fn patch_model_picker_cache_favorite(
        &mut self,
        entry_name: &str,
        effort: Option<&str>,
        route_provider: &str,
        route_api_method: &str,
        is_favorite: bool,
    ) {
        let Some(cache) = self.model_picker_cache.as_mut() else {
            return;
        };
        for entry in &mut cache.entries {
            if entry.name == entry_name
                && entry.effort.as_deref() == effort
                && entry.options.iter().any(|option| {
                    option.provider == route_provider && option.api_method == route_api_method
                })
            {
                entry.is_favorite = is_favorite;
            }
        }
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
        if self.open_cached_model_picker(&cache_signature, picker_started, preserve_input) {
            return;
        }

        // A picker already showing real entries (catalog-update refresh
        // with no cache to serve) stays painted while the rebuild runs in
        // the background; replacing it with a placeholder would flicker
        // and lose the user's place for no latency gain.
        let showing_real_entries = self
            .inline_interactive_state
            .as_ref()
            .is_some_and(|picker| {
                picker_is_runtime_model_picker(picker) && picker.entries.len() > 1
            });
        if showing_real_entries {
            if !preserve_input {
                self.input.clear();
                self.cursor_pos = 0;
            }
            if self.pending_model_picker_load.is_none() {
                self.start_model_picker_cache_refresh(cache_signature, picker_started);
                self.set_status_notice("Updating model routes\u{2026}");
            }
            return;
        }

        // Bounded synchronous paint: a small remote catalog already in
        // memory builds its entries in well under a frame, and painting
        // them directly keeps the first frame identical to the filled
        // picker. Everything else is unbounded work on the input thread —
        // local route building can wait on the provider catalog build
        // lock or rebuild the whole catalog, the remote fallback reads a
        // disk cache per uncovered model, and entry construction groups
        // and sorts the full route list — so it paints the loading
        // placeholder now and fills in from the background loader. That
        // synchronous build, run inside the keystroke that completed
        // `/model`, was the multi-second freeze before the picker opened.
        const SYNC_REMOTE_MAX_ROUTES: usize = 256;
        const SYNC_REMOTE_FALLBACK_MAX_MODELS: usize = 64;
        if self.is_remote
            && !self.remote_model_options.is_empty()
            && self.remote_model_options.len() <= SYNC_REMOTE_MAX_ROUTES
        {
            let routes_started = std::time::Instant::now();
            let mut routes = std::mem::take(&mut self.remote_model_options);
            self.extend_remote_routes_for_uncovered_models(&mut routes);
            let routes_ms = routes_started.elapsed().as_millis();
            let installed_routes = self.open_model_picker_with_routes(
                cache_signature,
                picker_started,
                routes,
                routes_ms,
                preserve_input,
                true,
            );
            let subscription = self.remote_provider_name.as_deref().is_some_and(|name| {
                name.eq_ignore_ascii_case(
                    crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME,
                )
            });
            if subscription {
                let cleaned: Vec<_> = installed_routes
                    .into_iter()
                    .filter(|route| {
                        route.api_method.eq_ignore_ascii_case(
                            crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD,
                        )
                    })
                    .collect();
                if !cleaned.is_empty() {
                    self.remote_model_options = cleaned;
                }
            } else {
                self.remote_model_options = installed_routes;
                self.patch_model_picker_cache_signature_after_remote_store();
            }
            return;
        }
        if self.is_remote
            && self.remote_model_options.is_empty()
            && !self.remote_available_entries.is_empty()
            && self.remote_available_entries.len() <= SYNC_REMOTE_FALLBACK_MAX_MODELS
        {
            let routes_started = std::time::Instant::now();
            let routes = self.build_remote_model_routes_fallback();
            let routes_ms = routes_started.elapsed().as_millis();
            let _ = self.open_model_picker_with_routes(
                cache_signature,
                picker_started,
                routes,
                routes_ms,
                preserve_input,
                true,
            );
            return;
        }

        self.open_loading_model_picker(&current_model, preserve_input);
        // Reopening while a load is already in flight reuses it instead
        // of restarting the catalog build from scratch.
        if self.pending_model_picker_load.is_none() {
            self.start_model_picker_cache_refresh(cache_signature, picker_started);
        }
    }

    /// Re-key the picker cache after the filtered routes are stored back
    /// as the remote catalog. The signature was computed from the
    /// pre-filter route markers, so without this the next open always
    /// missed the cache it had just filled.
    fn patch_model_picker_cache_signature_after_remote_store(&mut self) {
        if !self.is_remote || self.model_picker_cache.is_none() {
            return;
        }
        let current_model = self
            .remote_provider_model
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let config = crate::config::config();
        let available_efforts = inferred_reasoning_efforts(
            self.remote_provider_name.as_deref(),
            self.remote_provider_model.as_deref(),
        );
        let signature = self.model_picker_cache_signature(
            &current_model,
            config.provider.default_model.clone(),
            config.provider.default_provider.clone(),
            self.remote_reasoning_effort.clone(),
            &available_efforts,
        );
        if let Some(cache) = self.model_picker_cache.as_mut() {
            cache.signature = signature;
        }
    }
}

impl App {
    /// Paint the loading placeholder immediately; the background loader
    /// fills in real entries and `poll_model_picker_load` installs them
    /// preserving filter/selection/preview captured here.
    pub(super) fn open_loading_model_picker(&mut self, current_model: &str, preserve_input: bool) {
        let model_label = if current_model.trim().is_empty() || current_model == "unknown" {
            "Loading models…".to_string()
        } else {
            current_model.to_string()
        };
        let provider_label = if self.is_remote {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| "remote".to_string())
        } else {
            self.provider.name().to_string()
        };
        let position = preserve_input
            .then(|| {
                self.inline_interactive_state
                    .as_ref()
                    .and_then(ModelPickerPosition::capture)
            })
            .flatten();
        self.inline_view_state = None;
        self.inline_interactive_state = Some(InlineInteractiveState {
            kind: PickerKind::Model,
            filtered: vec![0],
            entries: vec![PickerEntry {
                name: model_label,
                options: vec![PickerOption {
                    provider: provider_label,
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
        if let Some(position) = position
            && let Some(picker) = self.inline_interactive_state.as_mut()
        {
            position.restore(picker);
        }
        if !preserve_input {
            self.input.clear();
            self.cursor_pos = 0;
        }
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
        // Snapshot the entry-build inputs now, while the signature they
        // belong to is current, and build the entries on the loader thread:
        // grouping/sorting thousands of routes plus the preference-store
        // reads used to run on the UI thread when the load completed,
        // stalling input right after the picker painted.
        let inputs = self.model_picker_build_inputs();
        let build = move || {
            let routes_started = std::time::Instant::now();
            let routes = build_routes();
            let routes_ms = routes_started.elapsed().as_millis();
            // Keep the unfiltered routes for the signature-drift fallback in
            // `poll_model_picker_load`; the built entries are the fast path.
            let fallback_routes = routes.clone();
            let built = build_model_picker_entries(&inputs, routes);
            let _ = tx.send(Ok(ModelPickerRoutesResult {
                routes: fallback_routes,
                routes_ms,
                built: Some(built),
            }));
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
            agent_picker: None,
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
        let agent_picker = pending.agent_picker;
        let picker_matches_request = self
            .inline_interactive_state
            .as_ref()
            .is_some_and(|picker| {
                if let Some(agent_picker) = agent_picker.as_ref() {
                    picker.kind == PickerKind::Model
                        && picker.entries.iter().any(|entry| {
                            matches!(
                                &entry.action,
                                PickerAction::AgentModelChoice { target, .. }
                                    if *target == agent_picker.target
                            )
                        })
                } else {
                    picker_is_runtime_model_picker(picker)
                }
            });
        if !picker_matches_request {
            // The picker was dismissed or replaced while loading. Do not
            // reopen it, but do keep the built entries: discarding them
            // meant a user who closed the picker before the load finished
            // paid the full cold rebuild on every subsequent open, so the
            // cache never engaged. Stored under the load's signature, the
            // next open serves them (stale-while-revalidate if it drifted).
            if let Ok(result) = received
                && let Some(built) = result.built
                && Self::should_cache_model_picker_entries(built.model_count, built.routes.len())
            {
                self.model_picker_cache = Some(ModelPickerCache {
                    created_at: std::time::Instant::now(),
                    signature: pending.signature,
                    entries: built.entries,
                    route_count: built.routes.len(),
                    model_count: built.model_count,
                });
            }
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
        let signature_drifted = current_signature != pending.signature;
        let signature = if signature_drifted {
            current_signature
        } else {
            pending.signature
        };

        match received {
            Ok(result) => {
                let agent_ui_state = agent_picker.as_ref().and_then(|_| {
                    self.inline_interactive_state.as_ref().map(|picker| {
                        let selected_name = picker
                            .filtered
                            .get(picker.selected)
                            .and_then(|&index| picker.entries.get(index))
                            .map(|entry| entry.name.clone());
                        (picker.filter.clone(), selected_name)
                    })
                });
                // Fast path: entries were built on the loader thread from
                // inputs snapshot under `pending.signature`. If the
                // signature drifted while loading, those inputs (current
                // model, config defaults, effort) may be stale, so rebuild
                // synchronously from the delivered routes as before.
                let installed_routes = match result.built {
                    Some(built) if !signature_drifted => self.install_built_model_picker(
                        signature,
                        pending.picker_started,
                        built,
                        result.routes_ms,
                        true,
                        true,
                    ),
                    _ => self.open_model_picker_with_routes(
                        signature,
                        pending.picker_started,
                        result.routes,
                        result.routes_ms,
                        true,
                        true,
                    ),
                };
                // Keep the extended/filtered routes as the remote catalog,
                // matching the synchronous remote open, and re-key the
                // cache to the stored-back markers so the next open hits.
                // AlphaCloud subscription catalogs are server-managed; keep
                // local synthetic/fallback routes from poisoning that state.
                if self.is_remote && !installed_routes.is_empty() {
                    let subscription = self.remote_provider_name.as_deref().is_some_and(|name| {
                        name.eq_ignore_ascii_case(
                            crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME,
                        )
                    });
                    if subscription {
                        let cleaned: Vec<_> = installed_routes
                            .into_iter()
                            .filter(|route| {
                                route.api_method.eq_ignore_ascii_case(
                                    crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD,
                                )
                            })
                            .collect();
                        if !cleaned.is_empty() {
                            self.remote_model_options = cleaned;
                        }
                    } else {
                        self.remote_model_options = installed_routes;
                        self.patch_model_picker_cache_signature_after_remote_store();
                    }
                }
                if let Some(agent_picker) = agent_picker {
                    self.configure_agent_model_picker(
                        agent_picker.target,
                        agent_picker.configured.as_deref(),
                        &agent_picker.inherit_summary,
                    );
                    if let (Some((filter, selected_name)), Some(picker)) =
                        (agent_ui_state, self.inline_interactive_state.as_mut())
                    {
                        picker.filter = filter;
                        picker.last_scored_filter.clear();
                        App::apply_inline_interactive_filter(picker);
                        if let Some(selected_name) = selected_name
                            && let Some(position) = picker.filtered.iter().position(|&index| {
                                picker.entries[index].name.as_str() == selected_name.as_str()
                            })
                        {
                            picker.selected = position;
                        }
                    }
                }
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

/// Everything the pure picker-entry build needs from `App`, snapshot so the
/// build can run on the background loader thread. Gathered under the same
/// cache signature the load was started with; `poll_model_picker_load`
/// discards the prebuilt entries if that signature drifted meanwhile.
pub(super) struct ModelPickerBuildInputs {
    pub(super) is_remote: bool,
    pub(super) current_model: String,
    pub(super) current_provider: String,
    pub(super) remote_provider_name: Option<String>,
    pub(super) config_default_model: Option<String>,
    pub(super) config_default_provider: Option<String>,
    pub(super) config_anthropic_effort: Option<String>,
    pub(super) config_openai_effort: Option<String>,
    pub(super) current_effort: Option<String>,
    pub(super) model_picker_providers: Option<Vec<String>>,
    pub(super) recent_auth_provider: Option<String>,
}

impl App {
    pub(super) fn model_picker_build_inputs(&self) -> ModelPickerBuildInputs {
        let current_model = if self.is_remote {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        } else {
            self.provider.model().to_string()
        };
        let current_provider = if self.is_remote {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| "remote".to_string())
        } else {
            self.provider.name().to_string()
        };
        let config = crate::config::config();
        ModelPickerBuildInputs {
            is_remote: self.is_remote,
            current_model,
            current_provider,
            remote_provider_name: self.remote_provider_name.clone(),
            config_default_model: config.provider.default_model.clone(),
            config_default_provider: config.provider.default_provider.clone(),
            config_anthropic_effort: config.provider.anthropic_reasoning_effort.clone(),
            config_openai_effort: config.provider.openai_reasoning_effort.clone(),
            current_effort: if self.is_remote {
                self.remote_reasoning_effort.clone()
            } else {
                self.provider.reasoning_effort()
            },
            model_picker_providers: config.provider.model_picker_providers.clone(),
            recent_auth_provider: self
                .recent_authenticated_provider
                .as_ref()
                .map(|(provider, _)| provider.clone()),
        }
    }
}

/// Build picker entries from routes. Pure with respect to `App` (reads only
/// process-global catalog/preference state), so the background loader runs
/// it off the UI thread and the synchronous open path shares the exact
/// same list construction, ordering, and selection semantics.
pub(super) fn build_model_picker_entries(
    inputs: &ModelPickerBuildInputs,
    routes: Vec<crate::provider::ModelRoute>,
) -> super::super::pending_operations::BuiltModelPicker {
    use std::collections::HashMap;

    let current_model = inputs.current_model.clone();
    let config_default_model = &inputs.config_default_model;
    let config_default_provider = &inputs.config_default_provider;
    let config_anthropic_effort = &inputs.config_anthropic_effort;
    let config_openai_effort = &inputs.config_openai_effort;
    let current_effort = &inputs.current_effort;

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

    let routes = if routes.is_empty() && inputs.is_remote && current_model != "unknown" {
        vec![crate::provider::ModelRoute {
            model: current_model.clone(),
            provider: inputs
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
    // The bundled automatic provider's only static model is an internal
    // routing alias. It must still produce a picker row (rendered under
    // its product display name, never raw): when another provider is
    // active, that alias route is the provider's *only* catalog row, so
    // dropping it made the configured provider vanish from /model
    // entirely. Catalog sources can also omit it (names-only or stale
    // snapshots), so synthesize the route whenever a real catalog loaded
    // without it. An explicit provider allowlist below may still hide it.
    let alphacloud_alias =
        crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    let remote_provider_is_alphacode_subscription =
        inputs.remote_provider_name.as_deref().is_some_and(|name| {
            name.eq_ignore_ascii_case(crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME)
        });
    if !remote_provider_is_alphacode_subscription
        && routes
            .iter()
            .any(|route| route.available && route.api_method != "current")
        && !routes.iter().any(|route| route.model == alphacloud_alias)
    {
        routes.push(crate::provider::ModelRoute {
            model: alphacloud_alias,
            provider: crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE
                .display_name
                .to_string(),
            api_method: format!(
                "openai-compatible:{}",
                crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
            ),
            available: true,
            detail: "AlphaCloud gateway".to_string(),
            cheapness: None,
        });
    }
    // Keep configured loopback providers visible even when their local
    // server is still starting or its first /models request has no cache.
    // This row is deliberately unavailable and cannot be selected.
    let mut pending_local_methods: std::collections::HashSet<String> = routes
        .iter()
        .filter(|route| {
            route.detail == crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL
        })
        .map(|route| route.api_method.clone())
        .collect();
    let available_methods: std::collections::HashSet<String> = routes
        .iter()
        .filter(|route| route.available)
        .map(|route| route.api_method.clone())
        .collect();
    for profile in crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .copied()
        .filter(|_| !inputs.is_remote)
    {
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            continue;
        }
        let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
        if !crate::provider_catalog::openai_compat_base_is_local(&resolved.api_base) {
            continue;
        }
        let api_method = format!("openai-compatible:{}", resolved.id);
        let already_present = pending_local_methods.contains(&api_method);
        let has_available_model = available_methods.contains(api_method.as_str());
        if !already_present && !has_available_model {
            pending_local_methods.insert(api_method.clone());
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
    let alphacloud_method = format!(
        "openai-compatible:{}",
        crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
    );
    for route in &mut routes {
        if crate::alphacode_provider_metadata::is_alphacloud_builtin_model(&route.model) {
            // Names-only/old catalogs classify every namespaced id as
            // OpenRouter. This virtual alias belongs to the direct profile.
            route.provider = crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE
                .display_name
                .to_string();
            route.api_method.clone_from(&alphacloud_method);
            route.available = true; // anonymous bundled profile
            route.cheapness = None;
        }
        if route.api_method == alphacloud_method {
            route.detail = "AlphaCloud gateway".to_string();
        }
    }
    // The AlphaCloud route is available automatically; keep its endpoint
    // details redacted by the route-cloaking layer above.
    let routes = crate::provider::dedupe_model_routes(routes);
    let routes = filter_available_model_routes(routes);
    let routes = filter_routes_by_provider_allowlist(
        routes,
        inputs.model_picker_providers.as_deref(),
        &current_model,
    );

    if routes.is_empty() {
        return super::super::pending_operations::BuiltModelPicker {
            entries: Vec::new(),
            routes,
            model_count: 0,
            available_entries: 0,
            per_provider: String::new(),
            grouping_ms: 0,
            timestamp_ms: 0,
            entries_ms: 0,
        };
    }

    let grouping_started = std::time::Instant::now();
    let mut model_order: Vec<String> = Vec::new();
    let mut model_options: HashMap<String, Vec<PickerOption>> = HashMap::new();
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
            crate::provider::ModelRouteApiMethod::OpenAiCompatible {
                profile_id: Some(ref profile_id),
            } if profile_id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID => 0,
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
    let openrouter_created_timestamps = crate::provider::openrouter::load_model_timestamp_index();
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

    let current_provider = inputs.current_provider.clone();
    let recent_auth_provider = inputs.recent_auth_provider.as_deref();

    let entries_started = std::time::Instant::now();
    let usage_store = load_model_picker_usage_store();
    let favorites_store = load_model_picker_favorites_store();
    let mut entries: Vec<PickerEntry> = Vec::new();
    for name in &model_order {
        let or_created = openrouter_created_timestamp(name);
        let created_date = or_created.map(format_created);
        let is_old = old_threshold_secs > 0
            && or_created
                .map(|timestamp| timestamp < old_threshold_secs)
                .unwrap_or(false);
        let mut entry_routes = model_options.remove(name).unwrap_or_default();
        entry_routes.sort_by_cached_key(route_sort_key);
        for route in &mut entry_routes {
            let matched_recent_auth = recent_auth_provider
                .is_some_and(|provider| route_matches_recent_auth(&route.provider, provider));
            if matched_recent_auth && !route.detail.contains("recently added") {
                route.detail = if route.detail.trim().is_empty() {
                    "recently added".to_string()
                } else {
                    let display =
                        crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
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
                // With no explicit effort, the collapsed representative
                // (`high`) carries the current marker; otherwise the
                // active model would show no current row at all.
                let effort_matches_current = *name == current_model
                    && (current_effort.as_deref() == Some(*effort)
                        || (current_effort.is_none() && *effort == "high"));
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
                    let (usage_score, is_favorite) = model_picker_preferences(
                        &usage_store,
                        &favorites_store,
                        name,
                        route,
                        Some(effort),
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
                        usage_score,
                        old: is_old,
                        created_date: created_date.clone(),
                        effort: Some(effort.to_string()),
                        is_default: is_config_default(name, route, Some(effort)),
                        is_favorite,
                    });
                }
            }
        }
        {
            for route in plain_routes {
                let is_recommended = model_picker_route_is_recommended(name, &route);
                let is_current =
                    model_picker_route_is_current(name, &route, &current_model, &current_provider);
                let is_default = is_config_default(name, &route, None);
                let (usage_score, is_favorite) =
                    model_picker_preferences(&usage_store, &favorites_store, name, &route, None);
                entries.push(PickerEntry {
                    name: name.clone(),
                    options: vec![route.clone()],
                    action: PickerAction::Model,
                    selected_option: 0,
                    is_current,
                    recommended: is_recommended,
                    recommendation_rank: model_picker_recommendation_rank(name),
                    usage_score,
                    old: is_old,
                    created_date: created_date.clone(),
                    effort: None,
                    is_default,
                    is_favorite,
                });
            }
        }
    }

    // Index sort with precomputed scalar keys: the previous
    // `sort_by_cached_key` cloned the entry name and active route's
    // provider/method into every key (three allocations per entry).
    // Comparing those fields in place yields the identical stable order.
    type PickerSortKey = (
        bool,
        bool,
        std::cmp::Reverse<bool>,
        bool,
        bool,
        std::cmp::Reverse<u32>,
        bool,
        usize,
        bool,
        bool,
    );
    let sort_keys: Vec<PickerSortKey> = entries
        .iter()
        .map(|entry| {
            let recent = entry
                .options
                .iter()
                .any(|option| option.detail.contains("recently added"));
            let is_automatic_free = entry
                .options
                .iter()
                .any(|option| option.api_method == alphacloud_method)
                && crate::alphacode_provider_metadata::is_alphacloud_builtin_model(
                    &model_entry_base_name(entry),
                );
            let available = entry.options.first().is_some_and(|route| route.available);
            // Configured/logged-in providers pin above the generic
            // catalog: a route the user can actually use through their
            // own provider/profile must not be buried under thousands of
            // aggregator rows, and an inactive configured provider stays
            // visible near the top of the unfiltered list.
            let configured = entry.options.iter().any(|option| {
                option.available
                    && (option.api_method.starts_with("openai-compatible:")
                        || (!matches!(option.provider.trim(), "" | "auto" | "—")
                            && option.api_method != "openrouter"))
            });
            (
                !recent,
                !entry.is_current,
                std::cmp::Reverse(is_automatic_free),
                !configured,
                !entry.is_favorite,
                std::cmp::Reverse(entry.usage_score),
                !entry.recommended,
                if entry.recommended {
                    entry.recommendation_rank
                } else {
                    usize::MAX
                },
                !available,
                entry.old,
            )
        })
        .collect();
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&a, &b| {
        sort_keys[a]
            .cmp(&sort_keys[b])
            .then_with(|| entries[a].name.cmp(&entries[b].name))
            .then_with(|| {
                entries[a]
                    .active_option()
                    .map(|route| &route.provider)
                    .cmp(&entries[b].active_option().map(|route| &route.provider))
            })
            .then_with(|| {
                entries[a]
                    .active_option()
                    .map(|route| &route.api_method)
                    .cmp(&entries[b].active_option().map(|route| &route.api_method))
            })
    });
    let mut slots: Vec<Option<PickerEntry>> = entries.into_iter().map(Some).collect();
    let expected_len = order.len();
    // `order` is a permutation of 0..len, so each slot is taken exactly
    // once; collect in order and drop any index that was already taken
    // (should not happen for a valid permutation, but never panic on it).
    let entries: Vec<PickerEntry> = order
        .into_iter()
        .filter_map(|index| slots.get_mut(index).and_then(Option::take))
        .collect();
    debug_assert_eq!(entries.len(), expected_len);
    let entries_ms = entries_started.elapsed().as_millis();

    // Per-provider breakdown for the always-on open summary. Distinct
    // providers are few, so normalize each distinct label once instead
    // of lowercasing/replacing a fresh string for every entry.
    let mut by_provider: Vec<(String, usize)> = Vec::new();
    let mut available_entries = 0usize;
    for entry in &entries {
        if let Some(route) = entry.active_option() {
            if route.available {
                available_entries += 1;
            }
            let raw = route.provider.trim();
            let existing = by_provider.iter_mut().find(|(key, _)| {
                if raw.is_empty() {
                    key == "unknown"
                } else {
                    key.len() == raw.len()
                        && key.chars().zip(raw.chars()).all(|(key_char, raw_char)| {
                            key_char == raw_char.to_ascii_lowercase()
                                || (raw_char == ' ' && key_char == '_')
                        })
                }
            });
            match existing {
                Some((_, count)) => *count += 1,
                None => {
                    let key = if raw.is_empty() {
                        "unknown".to_string()
                    } else {
                        raw.to_ascii_lowercase().replace(' ', "_")
                    };
                    by_provider.push((key, 1));
                }
            }
        }
    }
    by_provider.sort_by(|a, b| a.0.cmp(&b.0));
    let per_provider = by_provider
        .into_iter()
        .map(|(provider, count)| format!("{provider}:{count}"))
        .collect::<Vec<_>>()
        .join(",");

    super::super::pending_operations::BuiltModelPicker {
        entries,
        routes,
        model_count: model_order.len(),
        available_entries,
        per_provider,
        grouping_ms,
        timestamp_ms,
        entries_ms,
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
        let inputs = self.model_picker_build_inputs();
        let built = build_model_picker_entries(&inputs, routes);
        self.install_built_model_picker(
            cache_signature,
            picker_started,
            built,
            routes_ms,
            preserve_input,
            cache_entries,
        )
    }

    /// Install prebuilt picker entries: the only part of opening that must
    /// run on the UI thread (cache store, picker state, position restore).
    pub(super) fn install_built_model_picker(
        &mut self,
        cache_signature: ModelPickerCacheSignature,
        picker_started: std::time::Instant,
        built: super::super::pending_operations::BuiltModelPicker,
        routes_ms: u128,
        preserve_input: bool,
        cache_entries: bool,
    ) -> Vec<crate::provider::ModelRoute> {
        let super::super::pending_operations::BuiltModelPicker {
            entries,
            routes,
            model_count,
            available_entries,
            per_provider,
            grouping_ms,
            timestamp_ms,
            entries_ms,
        } = built;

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

        let total_ms = picker_started.elapsed().as_millis();
        if total_ms >= 250 || std::env::var("ALPHACODE_LOG_MODEL_PICKER_TIMING").is_ok() {
            crate::logging::info(&format!(
                "[TIMING] model_picker_open: remote={}, simplified={}, routes={}, models={}, entries={}, routes={}ms, grouping={}ms, timestamps={}ms, entries_sort={}ms, total={}ms",
                self.is_remote,
                crate::perf::tui_policy().simplified_model_picker,
                routes.len(),
                model_count,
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
            let inputs = self.model_picker_build_inputs();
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
                    ("models", model_count.to_string()),
                    ("entries", entries.len().to_string()),
                    ("entries_available", available_entries.to_string()),
                    ("current_model", inputs.current_model.clone()),
                    ("current_provider", inputs.current_provider.clone()),
                    (
                        "recent_auth_provider",
                        inputs
                            .recent_auth_provider
                            .as_deref()
                            .unwrap_or("none")
                            .to_string(),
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
        if cache_entries && Self::should_cache_model_picker_entries(model_count, routes.len()) {
            self.model_picker_cache = Some(ModelPickerCache {
                created_at: std::time::Instant::now(),
                signature: cache_signature,
                entries: entries.clone(),
                route_count: routes.len(),
                model_count,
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
