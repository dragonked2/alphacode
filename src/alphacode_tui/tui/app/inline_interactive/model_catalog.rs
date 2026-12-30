//! Model catalog.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RemoteModelCatalogCache {
    pub(super) version: u8,
    #[serde(default)]
    pub(super) origin: String,
    #[serde(flatten)]
    pub(super) snapshot: crate::alphacode_provider_core::ModelCatalogSnapshot,
    pub(super) observed_at_unix_secs: u64,
}

/// Result of applying an incoming remote model-catalog snapshot.
#[derive(Debug, Clone, Copy)]
pub(in crate::alphacode_tui::tui::app) struct CatalogReplaceOutcome {
    /// Provider name/model identity changed (terminal title needs refresh).
    pub(in crate::alphacode_tui::tui::app) provider_meta_changed: bool,
    /// Any catalog content changed. When false the snapshot was an exact
    /// duplicate and no cache invalidation, persistence, or redraw is needed.
    pub(in crate::alphacode_tui::tui::app) catalog_changed: bool,
}

pub(super) fn filter_available_model_routes(
    routes: Vec<crate::provider::ModelRoute>,
) -> Vec<crate::provider::ModelRoute> {
    // Provider catalogs intentionally retain unavailable routes for diagnostics
    // and auth lifecycle reporting. Keep those hidden from selection except for
    // a local-catalog loading marker: it tells users that the configured
    // provider is connected while clearly remaining nonselectable.
    routes
        .into_iter()
        .filter(|route| {
            route.available
                || route.detail
                    == crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL
        })
        .collect()
}

/// Apply the `provider.model_picker_providers` allowlist (issue #460).
///
/// Each allowlist entry can name a provider label ("openai", "llama.cpp",
/// "anthropic"), a route api method ("claude-oauth", "openrouter",
/// "openai-compatible:myprofile"), or a bare openai-compatible profile id
/// ("myprofile"). Matching is case/format-insensitive via the shared provider
/// label normalizer. Routes for the active model are always kept so the
/// current selection never disappears from the picker, and a filter that
/// matches nothing falls back to the unfiltered list instead of an empty
/// picker.
pub(super) fn filter_routes_by_provider_allowlist(
    routes: Vec<crate::provider::ModelRoute>,
    allowlist: Option<&[String]>,
    current_model: &str,
) -> Vec<crate::provider::ModelRoute> {
    use crate::alphacode_tui::provider::normalize_model_route_provider_label as normalize;

    let Some(allowlist) = allowlist else {
        return routes;
    };
    let allowed: HashSet<String> = allowlist
        .iter()
        .map(|entry| normalize(entry))
        .filter(|entry| !entry.is_empty())
        .collect();
    if allowed.is_empty() {
        return routes;
    }

    let mut keep = Vec::with_capacity(routes.len());
    for route in &routes {
        if route.model == current_model {
            keep.push(true);
            continue;
        }

        let provider = normalize(&route.provider);
        let api_method = normalize(&route.api_method);
        // "openai-compatible:myprofile" normalizes to "openaicompatible:myprofile";
        // also expose the bare profile id for convenience.
        let profile_id = route
            .api_method
            .split_once(':')
            .map(|(_, profile)| normalize(profile))
            .unwrap_or_default();
        let provider_allowed = match provider.as_str() {
            "claude" | "anthropic" => allowed.contains("claude") || allowed.contains("anthropic"),
            "gemini" | "google" => allowed.contains("gemini") || allowed.contains("google"),
            "copilot" | "githubcopilot" => {
                allowed.contains("copilot")
                    || allowed.contains("copilotcode")
                    || allowed.contains("githubcopilot")
            }
            "auto" => allowed.contains("auto") || allowed.contains("openrouter"),
            "bedrock" | "awsbedrock" => {
                allowed.contains("bedrock") || allowed.contains("awsbedrock")
            }
            _ => allowed.contains(provider.as_str()),
        };
        keep.push(
            provider_allowed
                || allowed.contains(api_method.as_str())
                || (!profile_id.is_empty() && allowed.contains(profile_id.as_str())),
        );
    }
    if !keep.iter().any(|include| *include) {
        routes
    } else {
        routes
            .into_iter()
            .zip(keep)
            .filter_map(|(route, include)| include.then_some(route))
            .collect()
    }
}

pub(super) fn remote_model_catalog_cache_path() -> Option<std::path::PathBuf> {
    crate::storage::app_config_dir()
        .ok()
        .map(|dir| dir.join(REMOTE_MODEL_CATALOG_CACHE_FILE))
}

pub(super) fn remote_model_catalog_cache_origin() -> String {
    crate::alphacode_app_core::server::socket_path()
        .to_string_lossy()
        .into_owned()
}

pub(super) fn remote_catalog_text_is_safe(
    value: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> bool {
    value.len() <= max_bytes
        && (allow_empty || !value.trim().is_empty())
        && !value.chars().any(char::is_control)
}

pub(super) fn remote_catalog_api_method_is_safe(api_method: &str) -> bool {
    use crate::alphacode_tui::provider::ModelRouteApiMethod as Method;
    match Method::parse(api_method) {
        Method::Other(_) | Method::Current => false,
        Method::OpenAiCompatible {
            profile_id: Some(profile_id),
        } => {
            profile_id.len() <= 128
                && profile_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        }
        _ => true,
    }
}

pub(super) fn remote_model_catalog_snapshot_is_safe(
    snapshot: &crate::alphacode_provider_core::ModelCatalogSnapshot,
) -> bool {
    if snapshot.available_models.len() > REMOTE_MODEL_CATALOG_MAX_ROUTES
        || snapshot.model_routes.len() > REMOTE_MODEL_CATALOG_MAX_ROUTES
    {
        return false;
    }
    if snapshot.provider_name.as_deref().is_some_and(|value| {
        !remote_catalog_text_is_safe(value, REMOTE_MODEL_CATALOG_MAX_PROVIDER_BYTES, false)
    }) || snapshot.provider_model.as_deref().is_some_and(|value| {
        !remote_catalog_text_is_safe(value, REMOTE_MODEL_CATALOG_MAX_MODEL_BYTES, false)
    }) {
        return false;
    }
    if snapshot.available_models.iter().any(|model| {
        !remote_catalog_text_is_safe(model, REMOTE_MODEL_CATALOG_MAX_MODEL_BYTES, false)
    }) {
        return false;
    }
    snapshot.model_routes.iter().all(|route| {
        remote_catalog_text_is_safe(&route.model, REMOTE_MODEL_CATALOG_MAX_MODEL_BYTES, false)
            && remote_catalog_text_is_safe(
                &route.provider,
                REMOTE_MODEL_CATALOG_MAX_PROVIDER_BYTES,
                false,
            )
            && remote_catalog_text_is_safe(
                &route.api_method,
                REMOTE_MODEL_CATALOG_MAX_PROVIDER_BYTES,
                false,
            )
            && remote_catalog_text_is_safe(
                &route.detail,
                REMOTE_MODEL_CATALOG_MAX_DETAIL_BYTES,
                true,
            )
            && remote_catalog_api_method_is_safe(&route.api_method)
    })
}

pub(super) fn remote_model_catalog_cache_is_fresh(
    cache: &RemoteModelCatalogCache,
    now: u64,
) -> bool {
    cache.observed_at_unix_secs <= now.saturating_add(5 * 60)
        && now.saturating_sub(cache.observed_at_unix_secs)
            <= REMOTE_MODEL_CATALOG_CACHE_MAX_AGE_SECS
}

pub(super) fn remote_model_catalog_observed_at_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn remote_model_catalog_snapshot(
        &self,
    ) -> crate::alphacode_provider_core::ModelCatalogSnapshot {
        crate::alphacode_provider_core::ModelCatalogSnapshot::new(
            self.remote_provider_name.clone(),
            self.remote_provider_model.clone(),
            self.remote_available_entries.clone(),
            self.remote_model_options.clone(),
        )
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn replace_remote_model_catalog_snapshot(
        &mut self,
        snapshot: crate::alphacode_provider_core::ModelCatalogSnapshot,
    ) -> CatalogReplaceOutcome {
        let mut provider_meta_changed = false;
        let mut provider_name_changed = false;
        if let Some(name) = snapshot.provider_name
            && self.remote_provider_name.as_deref() != Some(name.as_str())
        {
            self.remote_provider_name = Some(name);
            provider_meta_changed = true;
            provider_name_changed = true;
        }
        if let Some(model) = snapshot.provider_model
            && self.remote_provider_model.as_deref() != Some(model.as_str())
        {
            self.update_context_limit_for_model(&model);
            self.remote_provider_model = Some(model);
            provider_meta_changed = true;
        }
        // A names-only snapshot (models without route expansion) arrives when the
        // server downgrades an oversized AvailableModelsUpdated frame. Keep the
        // previously known detailed routes in that case; the picker synthesizes
        // fallback routes for any newly appearing models. If the provider
        // identity changed, the old routes are stale and must be dropped.
        let names_only = snapshot.model_routes.is_empty() && !snapshot.available_models.is_empty();
        let replace_routes = !names_only || provider_name_changed;
        // Shared-server bus chatter rebroadcasts the catalog frequently (every
        // session's refresh fans out to every connected client). When nothing
        // actually changed, skip the invalidation entirely: invalidating here
        // forces a picker-cache rebuild, an ~100KB cache rewrite to disk, and a
        // full-frame redraw on every idle client, which starves the input line.
        let catalog_changed = provider_meta_changed
            || self.remote_available_entries != snapshot.available_models
            || (replace_routes && self.remote_model_options != snapshot.model_routes);
        if !catalog_changed {
            return CatalogReplaceOutcome {
                provider_meta_changed,
                catalog_changed,
            };
        }
        self.remote_available_entries = snapshot.available_models;
        if replace_routes {
            self.remote_model_options = snapshot.model_routes;
        }
        self.invalidate_model_picker_cache();
        CatalogReplaceOutcome {
            provider_meta_changed,
            catalog_changed,
        }
    }
}

impl App {
    /// Ensure every advertised remote model has at least one picker route.
    ///
    /// Detailed route expansion can lag behind the model-name catalog (stale
    /// disk cache, names-only catalog updates). Without this, newly released
    /// models are invisible in the picker even though the server lists them.
    ///
    /// A model also needs re-synthesis when its persisted routes predate an
    /// auth method: an older session may have baked an OAuth-only fallback
    /// route into the cache, which would otherwise permanently hide the
    /// API-key route for that model.
    pub(super) fn append_alphacode_subscription_routes_static(
        remote_available_entries: &[String],
        routes: &mut Vec<crate::provider::ModelRoute>,
        require_credentials: bool,
        require_remote_advertisement: bool,
    ) {
        if require_credentials && !crate::subscription_catalog::has_credentials() {
            return;
        }

        let tier = crate::subscription_catalog::effective_tier();
        let existing: HashSet<&str> = routes
            .iter()
            .filter(|route| {
                route
                    .api_method
                    .eq_ignore_ascii_case(crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD)
            })
            .filter_map(|route| crate::subscription_catalog::canonical_model_id(&route.model))
            .collect();
        let advertised = require_remote_advertisement.then(|| {
            remote_available_entries
                .iter()
                .filter_map(|available| crate::subscription_catalog::canonical_model_id(available))
                .collect::<HashSet<_>>()
        });
        let missing_models: Vec<_> = crate::subscription_catalog::curated_models()
            .iter()
            .filter(|model| {
                tier.allows(model.min_tier)
                    && !existing.contains(model.id)
                    && advertised
                        .as_ref()
                        .is_none_or(|advertised| advertised.contains(model.id))
            })
            .collect();
        drop(existing);
        for model in missing_models {
            routes.push(crate::provider::ModelRoute {
                model: model.id.to_string(),
                provider: crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string(),
                api_method: crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                available: true,
                detail: crate::subscription_catalog::routing_policy_detail(model),
                cheapness: None,
            });
        }
    }
}

impl App {
    pub(super) fn extend_remote_routes_for_uncovered_models(
        &self,
        routes: &mut Vec<crate::provider::ModelRoute>,
    ) {
        if !self.is_remote {
            return;
        }
        Self::extend_remote_routes_for_uncovered_models_static(
            self.remote_provider_name.as_deref(),
            &self.remote_available_entries,
            routes,
        );
    }
}

impl App {
    /// Self-free variant of the route extension so the background picker
    /// loader can run it off the UI thread with cloned catalog state.
    pub(super) fn extend_remote_routes_for_uncovered_models_static(
        remote_provider_name: Option<&str>,
        remote_available_entries: &[String],
        routes: &mut Vec<crate::provider::ModelRoute>,
    ) {
        if remote_available_entries.is_empty() {
            return;
        }
        // Alphacode subscription routes are a complete, server-managed catalog.
        // Do not mix in locally configured Anthropic/OpenAI credentials merely
        // because a curated model also belongs to one of those upstreams.
        let provider_is_alphacode_subscription = remote_provider_name.is_some_and(|name| {
            name.eq_ignore_ascii_case(crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME)
        });
        if provider_is_alphacode_subscription {
            routes.clear();
            Self::append_alphacode_subscription_routes_static(
                remote_available_entries,
                routes,
                false,
                false,
            );
            return;
        }
        let poisoned_by_alphacode_subscription = !routes.is_empty()
            && routes.iter().all(|route| {
                route
                    .api_method
                    .eq_ignore_ascii_case(crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD)
            });
        if poisoned_by_alphacode_subscription {
            // Version 1 could turn a mixed provider catalog into all-Alphacode rows
            // after seeing just one managed subscription route. Rebuild ordinary
            // routes from the names catalog, then append only the current tier's
            // actual subscription entitlements.
            *routes = crate::provider::remote_model_routes_fallback(
                remote_provider_name,
                remote_available_entries,
            );
            Self::append_alphacode_subscription_routes_static(
                remote_available_entries,
                routes,
                false,
                true,
            );
            return;
        }
        let mut methods_by_model: std::collections::HashMap<&str, HashSet<&str>> =
            std::collections::HashMap::new();
        for route in routes.iter() {
            methods_by_model
                .entry(route.model.as_str())
                .or_default()
                .insert(route.api_method.as_str());
        }
        let auth = crate::alphacode_base::auth::AuthStatus::check_fast();
        let bedrock_available = auth.bedrock
            != crate::alphacode_base::auth::AuthState::NotConfigured
            || crate::provider::bedrock::BedrockProvider::has_credentials();
        let missing: Vec<String> = remote_available_entries
            .iter()
            .filter(|model| match methods_by_model.get(model.as_str()) {
                None => true,
                Some(methods) => {
                    // Poisoned caches pin models to placeholder rows forever;
                    // see inline_interactive_placeholder_routes.rs.
                    let placeholder_only =
                        placeholder_routes::methods_are_placeholder_only(methods.iter());
                    let missing_anthropic_method = crate::provider::provider_for_model(model)
                        == Some("claude")
                        && !model.contains('/')
                        && ((auth.anthropic.has_api_key && !methods.contains("claude-api"))
                            || (auth.anthropic.has_oauth && !methods.contains("claude-oauth")));
                    let missing_bedrock_method = bedrock_available
                        && crate::provider::bedrock::BedrockProvider::is_bedrock_model_id(model)
                        && !methods.contains("bedrock");
                    placeholder_only || missing_anthropic_method || missing_bedrock_method
                }
            })
            .cloned()
            .collect();
        if !missing.is_empty() {
            let existing: HashSet<(&str, &str, &str)> = routes
                .iter()
                .map(|route| {
                    (
                        route.model.as_str(),
                        route.provider.as_str(),
                        route.api_method.as_str(),
                    )
                })
                .collect();
            let additions: Vec<_> =
                crate::provider::remote_model_routes_fallback(remote_provider_name, &missing)
                    .into_iter()
                    .filter(|route| {
                        !existing.contains(&(
                            route.model.as_str(),
                            route.provider.as_str(),
                            route.api_method.as_str(),
                        ))
                    })
                    .collect();
            drop(existing);
            routes.extend(additions);
        }
        // Detailed provider hydration describes ordinary configured routes. A
        // signed-in Alphacode subscriber still needs the managed route for each
        // entitled curated model alongside those Anthropic/OpenAI/etc. rows.
        // The curated client catalog is versioned with the backend and is the
        // authority for managed subscription entitlements. Do not hide newly
        // launched subscription models behind a stale remote names snapshot.
        Self::append_alphacode_subscription_routes_static(
            remote_available_entries,
            routes,
            true,
            false,
        );
    }
}

impl App {
    pub(super) fn hydrate_remote_model_catalog_snapshot(
        &mut self,
        snapshot: crate::alphacode_provider_core::ModelCatalogSnapshot,
    ) -> bool {
        if !snapshot.has_routes() {
            return false;
        }

        if self.remote_provider_name.is_none() {
            self.remote_provider_name = snapshot.provider_name;
        }
        if self.remote_provider_model.is_none() {
            self.remote_provider_model = snapshot.provider_model;
        }
        if self.remote_available_entries.is_empty() {
            self.remote_available_entries = snapshot.available_models;
        }
        self.remote_model_options = snapshot.model_routes;
        self.invalidate_model_picker_cache();
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn persist_remote_model_catalog_cache(&self) {
        if !self.is_remote || self.remote_model_options.is_empty() {
            return;
        }

        let mut snapshot = self.remote_model_catalog_snapshot();
        // Never persist placeholder routes; see
        // inline_interactive_placeholder_routes.rs.
        snapshot
            .model_routes
            .retain(|route| !placeholder_routes::is_placeholder_route_method(&route.api_method));
        if snapshot.model_routes.is_empty() {
            return;
        }
        if !remote_model_catalog_snapshot_is_safe(&snapshot) {
            let signature = format!(
                "invalid-remote-catalog:{}:{}:{}:{}",
                snapshot.provider_name.as_deref().unwrap_or(""),
                snapshot.provider_model.as_deref().unwrap_or(""),
                snapshot.available_models.len(),
                snapshot.model_routes.len()
            );
            crate::logging::warn_once_signature(&signature, || {
                "Refusing to persist an invalid remote model catalog".to_string()
            });
            return;
        }

        let Some(path) = remote_model_catalog_cache_path() else {
            return;
        };
        let cache = RemoteModelCatalogCache {
            version: REMOTE_MODEL_CATALOG_CACHE_VERSION,
            origin: remote_model_catalog_cache_origin(),
            snapshot,
            observed_at_unix_secs: remote_model_catalog_observed_at_unix_secs(),
        };
        // This cache is rebuilt from the daemon. Atomic replacement is enough;
        // a durable disk flush here would stall the input loop on catalog updates.
        if let Err(error) = crate::storage::write_json_fast(&path, &cache) {
            crate::logging::warn(&format!(
                "Failed to persist remote model catalog cache {}: {}",
                path.display(),
                error
            ));
        }
    }
}

impl App {
    pub(super) fn hydrate_remote_model_catalog_cache(&mut self) -> bool {
        if !self.is_remote || !self.remote_model_options.is_empty() {
            return false;
        }

        let Some(snapshot) = Self::load_remote_model_catalog_cache_snapshot() else {
            return false;
        };
        self.hydrate_remote_model_catalog_snapshot(snapshot)
    }

    /// Read and validate the persisted remote catalog snapshot. Pure file
    /// I/O with no `App` state, so the background picker loader can run it
    /// off the input thread; the synchronous hydrate above is for callers
    /// that already hold a catalog-shaped hole to fill.
    pub(super) fn load_remote_model_catalog_cache_snapshot()
    -> Option<crate::alphacode_provider_core::ModelCatalogSnapshot> {
        let path = remote_model_catalog_cache_path()?;
        if std::fs::metadata(&path)
            .ok()
            .is_some_and(|metadata| metadata.len() > REMOTE_MODEL_CATALOG_CACHE_MAX_BYTES)
        {
            crate::logging::warn(&format!(
                "Ignoring oversized remote model catalog cache {}",
                path.display()
            ));
            return None;
        }
        let cache = crate::storage::read_json::<RemoteModelCatalogCache>(&path).ok()?;
        if cache.version != REMOTE_MODEL_CATALOG_CACHE_VERSION
            || cache.origin != remote_model_catalog_cache_origin()
            || !remote_model_catalog_cache_is_fresh(
                &cache,
                remote_model_catalog_observed_at_unix_secs(),
            )
            || !remote_model_catalog_snapshot_is_safe(&cache.snapshot)
            || !cache.snapshot.has_routes()
        {
            return None;
        }
        Some(cache.snapshot)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn invalidate_model_picker_cache(&mut self) {
        // Keep the entries as a stale-while-revalidate paint: the revision
        // bump makes the next open serve them immediately and refresh in
        // the background instead of rebuilding routes/entries on the input
        // thread. Dropping them here is what turned every catalog update,
        // auth change, and model switch into a cold synchronous rebuild on
        // the next `/model`. A completed refresh replaces the entries, and
        // an empty/single-model result still clears them at install time.
        self.model_picker_catalog_revision = self.model_picker_catalog_revision.wrapping_add(1);
        self.pending_model_picker_load = None;
        self.model_picker_load_request_id = self.model_picker_load_request_id.wrapping_add(1);
    }
}

impl App {
    pub(super) fn model_route_cache_marker(route: &crate::provider::ModelRoute) -> String {
        format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
            route.model, route.provider, route.api_method, route.available, route.detail
        )
    }
}

impl App {
    pub(super) fn model_picker_cache_signature(
        &self,
        current_model: &str,
        config_default_model: Option<String>,
        config_default_provider: Option<String>,
        current_effort: Option<String>,
        available_efforts: &[&str],
    ) -> ModelPickerCacheSignature {
        ModelPickerCacheSignature {
            is_remote: self.is_remote,
            provider_name: if self.is_remote {
                self.remote_provider_name
                    .clone()
                    .unwrap_or_else(|| "remote".to_string())
            } else {
                self.provider.name().to_string()
            },
            current_model: current_model.to_string(),
            config_default_model,
            config_default_provider,
            reasoning_effort: current_effort,
            available_efforts: available_efforts
                .iter()
                .map(|effort| (*effort).to_string())
                .collect(),
            simplified_model_picker: crate::perf::tui_policy().simplified_model_picker,
            catalog_revision: self.model_picker_catalog_revision,
            remote_provider_name: self.remote_provider_name.clone(),
            remote_available_len: self.remote_available_entries.len(),
            remote_available_first: self.remote_available_entries.first().cloned(),
            remote_available_last: self.remote_available_entries.last().cloned(),
            remote_routes_len: self.remote_model_options.len(),
            remote_routes_first: self
                .remote_model_options
                .first()
                .map(Self::model_route_cache_marker),
            remote_routes_last: self
                .remote_model_options
                .last()
                .map(Self::model_route_cache_marker),
        }
    }
}
