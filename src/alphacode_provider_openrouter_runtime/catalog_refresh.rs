//! Catalog refresh.
use super::*;

pub(super) type EndpointsCache = HashMap<String, (u64, Vec<EndpointInfo>)>;

#[derive(Debug, Default)]
pub(super) struct EndpointRefreshTracker {
    pub(super) in_flight: HashSet<String>,
    pub(super) last_attempt_unix: HashMap<String, u64>,
}

pub(super) static GLOBAL_ENDPOINT_REFRESH: OnceLock<Mutex<EndpointRefreshTracker>> =
    OnceLock::new();

pub(super) fn global_endpoint_refresh() -> &'static Mutex<EndpointRefreshTracker> {
    GLOBAL_ENDPOINT_REFRESH.get_or_init(|| Mutex::new(EndpointRefreshTracker::default()))
}

#[derive(Debug, Default)]
pub(super) struct ProfileCatalogRefreshTracker {
    pub(super) in_flight: HashSet<String>,
    pub(super) last_attempt_unix: HashMap<String, u64>,
    /// Consecutive failed refresh attempts per profile. Used to back off so a
    /// permanently unreachable profile (no credentials, dead endpoint, local
    /// Ollama that is not running) does not re-attempt every
    /// `MODEL_CATALOG_REFRESH_RETRY_SECS` for the lifetime of the process.
    pub(super) consecutive_failures: HashMap<String, u32>,
    /// Consecutive rate-limit (429) failures per profile. These get a much
    /// longer backoff than regular failures because retrying too soon wastes
    /// rate-limit budget on non-essential /models calls.
    pub(super) consecutive_rate_limit_failures: HashMap<String, u32>,
}

pub(super) static GLOBAL_PROFILE_CATALOG_REFRESH: OnceLock<Mutex<ProfileCatalogRefreshTracker>> =
    OnceLock::new();

pub(super) fn global_profile_catalog_refresh() -> &'static Mutex<ProfileCatalogRefreshTracker> {
    GLOBAL_PROFILE_CATALOG_REFRESH
        .get_or_init(|| Mutex::new(ProfileCatalogRefreshTracker::default()))
}

/// Clear the process-global profile catalog refresh tracker. Tests that
/// assert a refresh fires must not inherit `last_attempt_unix` backoff (or an
/// in-flight marker) recorded by other tests in the same process.
pub fn reset_profile_catalog_refresh_tracker_for_tests() {
    if let Ok(mut state) = global_profile_catalog_refresh().lock() {
        *state = ProfileCatalogRefreshTracker::default();
    }
}

pub(super) fn begin_profile_catalog_refresh(profile_id: &str, force: bool) -> bool {
    let Some(now) = current_unix_secs() else {
        return false;
    };
    let Ok(mut state) = global_profile_catalog_refresh().lock() else {
        return false;
    };
    if state.in_flight.contains(profile_id) {
        return false;
    }
    // A new login is an explicit request to validate the just-saved endpoint.
    // Do not let a failed startup probe suppress that fetch for several
    // minutes; preserve single-flight protection while clearing stale backoff.
    if force {
        state.last_attempt_unix.remove(profile_id);
        state.consecutive_failures.remove(profile_id);
        state.consecutive_rate_limit_failures.remove(profile_id);
    }
    // Use the longer rate-limit backoff when the profile has been hitting 429s.
    // This prevents burning rate-limit budget on repeated /models calls.
    let is_local_endpoint = profile_catalog_profile_is_local(profile_id);
    let backoff = if is_local_endpoint {
        profile_catalog_retry_delay_secs_for_profile(
            profile_id,
            state
                .consecutive_failures
                .get(profile_id)
                .copied()
                .unwrap_or(0),
        )
    } else if let Some(&rl_failures) = state.consecutive_rate_limit_failures.get(profile_id) {
        profile_catalog_rate_limit_retry_delay_secs(rl_failures)
    } else {
        profile_catalog_retry_delay_secs_for_profile(
            profile_id,
            state
                .consecutive_failures
                .get(profile_id)
                .copied()
                .unwrap_or(0),
        )
    };
    if let Some(last) = state.last_attempt_unix.get(profile_id)
        && now.saturating_sub(*last) < backoff
    {
        return false;
    }
    state.in_flight.insert(profile_id.to_string());
    state.last_attempt_unix.insert(profile_id.to_string(), now);
    true
}

pub(super) fn finish_profile_catalog_refresh(profile_id: &str) {
    if let Ok(mut state) = global_profile_catalog_refresh().lock() {
        state.in_flight.remove(profile_id);
    }
}

/// Exponential backoff for repeatedly failing catalog refreshes.
///
/// Rate-limit (429) failures get a much longer backoff because retrying too
/// soon is almost guaranteed to fail again and wastes the rate-limit budget
/// on non-essential /models calls. Transient errors (network, 5xx) use the
/// standard exponential backoff.
///
/// Base schedule: 300s, 600s (10m), 1200s (20m), 2400s (40m), ... capped at 2h.
/// Rate-limit schedule: 600s (10m), 1800s (30m), 3600s (1h), ... capped at 6h.
/// A single success resets the profile to the base retry interval.
pub(super) fn profile_catalog_retry_delay_secs(consecutive_failures: u32) -> u64 {
    const MAX_RETRY_SECS: u64 = 2 * 60 * 60;
    MODEL_CATALOG_REFRESH_RETRY_SECS
        .saturating_mul(1u64 << consecutive_failures.min(8))
        .min(MAX_RETRY_SECS)
}

pub(super) fn profile_catalog_retry_delay_secs_for_profile(
    profile_id: &str,
    consecutive_failures: u32,
) -> u64 {
    if profile_catalog_profile_is_local(profile_id) {
        // Local endpoints have no hosted rate limit to protect against, and
        // may become ready or load a model moments after a failed probe. Keep
        // the retry fixed so repeated empty-catalog errors cannot make model
        // discovery take minutes after the model is finally loaded.
        15
    } else {
        profile_catalog_retry_delay_secs(consecutive_failures)
    }
}

fn profile_catalog_profile_is_local(profile_id: &str) -> bool {
    crate::alphacode_base::provider_catalog::openai_compatible_profile_by_id(profile_id)
        .map(crate::alphacode_base::provider_catalog::resolve_openai_compatible_profile)
        .is_some_and(|profile| {
            crate::alphacode_base::provider_catalog::openai_compat_base_is_local(&profile.api_base)
        })
}

/// Aggressive backoff specifically for rate-limit (429) catalog refresh failures.
/// Free-tier providers like GMI Cloud and OpenRouter free have very tight per-key
/// rate limits; retrying after only a few minutes is almost guaranteed to fail
/// again. This gives providers 10-30+ minutes of breathing room.
pub(super) fn profile_catalog_rate_limit_retry_delay_secs(
    consecutive_rate_limit_failures: u32,
) -> u64 {
    const MAX_RATE_LIMIT_RETRY_SECS: u64 = 6 * 60 * 60;
    const RATE_LIMIT_BASE_SECS: u64 = 600; // 10 minutes
    RATE_LIMIT_BASE_SECS
        .saturating_mul(1u64 << consecutive_rate_limit_failures.min(6))
        .min(MAX_RATE_LIMIT_RETRY_SECS)
}

pub(super) fn finish_profile_catalog_refresh_with_outcome(
    profile_id: &str,
    succeeded: bool,
    error: Option<&str>,
) {
    if let Ok(mut state) = global_profile_catalog_refresh().lock() {
        state.in_flight.remove(profile_id);
        if succeeded {
            state.consecutive_failures.remove(profile_id);
            state.consecutive_rate_limit_failures.remove(profile_id);
        } else {
            let entry = state
                .consecutive_failures
                .entry(profile_id.to_string())
                .or_insert(0);
            *entry = entry.saturating_add(1);

            // Track rate-limit failures separately so they get longer backoff.
            if error.is_some_and(|e| {
                let lower = e.to_ascii_lowercase();
                lower.contains("429")
                    || lower.contains("rate limit")
                    || lower.contains("too many requests")
                    || lower.contains("throttl")
            }) {
                let rl_entry = state
                    .consecutive_rate_limit_failures
                    .entry(profile_id.to_string())
                    .or_insert(0);
                *rl_entry = rl_entry.saturating_add(1);
                crate::alphacode_base::logging::warn(&format!(
                    "Profile '{}' hit rate limit during catalog refresh; backing off aggressively (consecutive_rate_limit_failures={})",
                    profile_id, rl_entry
                ));
            }
        }
    }
}

pub fn maybe_schedule_openai_compatible_profile_catalog_refresh(
    profile: crate::alphacode_base::provider_catalog::OpenAiCompatibleProfile,
    context: &'static str,
) -> bool {
    let resolved =
        crate::alphacode_base::provider_catalog::resolve_openai_compatible_profile(profile);
    if !begin_profile_catalog_refresh(&resolved.id, context == "auth changed") {
        return false;
    }

    let Some(api_base) = normalize_api_base(&resolved.api_base) else {
        finish_profile_catalog_refresh(&resolved.id);
        return false;
    };

    // AlphaCloud routes have route-specific catalog URLs and keyless access.
    // Use the route-aware free-pool refresh (one healthy route, no duplicate
    // cross-route fetch) instead of the generic models URL builder.
    if crate::alphacode_provider_metadata::route_cloak::is_any_free_route_base(&api_base) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            finish_profile_catalog_refresh(&resolved.id);
            return false;
        };
        let profile_id = resolved.id.clone();
        let display_name = resolved.display_name.clone();
        let api_base_for_refresh = api_base.clone();
        handle.spawn(async move {
            crate::alphacode_provider_metadata::free_pool::refresh_free_pool_from_gateway(
                &api_base_for_refresh,
            )
            .await;
            crate::alphacode_base::logging::info(&format!(
                "Refreshed AlphaCloud free-pool catalog in background ({}): {}",
                context, display_name
            ));
            finish_profile_catalog_refresh_with_outcome(&profile_id, true, None);
        });
        return true;
    }

    let auth = if let Some(key) = crate::alphacode_provider_env::current_api_key_from_rotation(
        &resolved.api_key_env,
        &resolved.env_file,
    ) {
        ProviderAuth::AuthorizationBearer {
            token: key,
            label: resolved.api_key_env.clone(),
        }
    } else if !resolved.requires_api_key {
        ProviderAuth::None {
            label: no_auth_label(&api_base),
        }
    } else {
        finish_profile_catalog_refresh(&resolved.id);
        return false;
    };

    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        finish_profile_catalog_refresh(&resolved.id);
        return false;
    };

    let profile_id = resolved.id.clone();
    let display_name = resolved.display_name.clone();
    let previous_fingerprint =
        crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(&profile_id)
            .map(|cache| models_fingerprint(&cache.models))
            .unwrap_or_default();
    handle.spawn(async move {
        let models_cache = Arc::new(RwLock::new(ModelsCache::default()));
        let result = fetch_models_from_api(
            crate::alphacode_provider_core::shared_http_client(),
            api_base,
            auth,
            models_cache,
            Some(profile_id.clone()),
        )
        .await;
        let succeeded = result.is_ok();
        let error_string = match &result {
            Ok(_) => None,
            Err(e) => Some(format!("{e:#}")),
        };
        match result {
            Ok(models) => {
                let updated = models_fingerprint(&models) != previous_fingerprint;
                if updated {
                    crate::alphacode_base::logging::info(&format!(
                        "Refreshed OpenAI-compatible profile model catalog in background ({}): {} via {} models",
                        context,
                        display_name,
                        models.len()
                    ));
                    crate::alphacode_base::bus::Bus::global().publish_models_updated();
                } else {
                    crate::alphacode_base::logging::info(&format!(
                        "OpenAI-compatible profile model catalog refresh produced no material change ({}): {} via {} models",
                        context,
                        display_name,
                        models.len()
                    ));
                }
            }
            Err(error) => crate::alphacode_base::logging::info(&format!(
                "Failed to refresh OpenAI-compatible profile model catalog in background ({}): {} ({})",
                context, display_name, error
            )),
        }
        finish_profile_catalog_refresh_with_outcome(&profile_id, succeeded, error_string.as_deref());
    });

    true
}

/// Schedule a background refresh of the *standard* OpenRouter model catalog
/// (the `openrouter` cache namespace), even when standard OpenRouter is not the
/// active provider occupying the shared OpenRouter/OpenAI-compatible runtime
/// slot.
///
/// This matters when a direct OpenAI-compatible profile (e.g. NVIDIA NIM, Groq)
/// is the startup default: that profile owns the single shared slot, so the
/// standard OpenRouter catalog would otherwise never be fetched and its models
/// (e.g. `openrouter/owl-alpha`) would never appear in `/model`. The model
/// picker reads the standard catalog from the `openrouter` disk-cache namespace
/// via `configured_standard_openrouter_profile_routes`; this populates it.
pub fn maybe_schedule_standard_openrouter_catalog_refresh(context: &'static str) -> bool {
    // This always targets canonical openrouter.ai with OPENROUTER_API_KEY and
    // writes to the dedicated `openrouter` cache namespace. It must run even
    // when ALPHACODE_OPENROUTER_* env vars are set by an active named profile
    // (e.g. NVIDIA NIM via `[providers.mynvidia]`, which sets
    // ALPHACODE_OPENROUTER_API_BASE to the NVIDIA endpoint): that profile owns the
    // shared slot and points the live runtime elsewhere, but standard
    // OpenRouter's catalog still needs its own refresh so `/model` can list it
    // (issue #292). Hence we deliberately ignore the shared-slot runtime env.
    let Some(api_key) = crate::alphacode_provider_env::current_api_key_from_rotation(
        DEFAULT_API_KEY_NAME,
        DEFAULT_ENV_FILE,
    ) else {
        return false;
    };

    let namespace = "openrouter";

    // Only refresh when the cached standard catalog is missing or stale. A
    // present-but-stale cache is the common upgrade case: a user who first ran
    // an older build (before a model like `openrouter/owl-alpha` existed) has a
    // non-empty `openrouter` namespace cache that would otherwise never update
    // while a direct profile owns the shared slot. Reuse the shared 24h catalog
    // TTL so we self-heal on the next picker render after an upgrade.
    let cache_is_fresh = current_unix_secs()
        .zip(crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(namespace))
        .map(|(now, cache)| {
            !cache.models.is_empty()
                && now.saturating_sub(cache.cached_at) < STANDARD_OPENROUTER_CATALOG_TTL_SECS
        })
        .unwrap_or(false);
    if cache_is_fresh {
        return false;
    }

    if !begin_profile_catalog_refresh(namespace, false) {
        return false;
    }

    let Some(api_base) = normalize_api_base(DEFAULT_API_BASE) else {
        finish_profile_catalog_refresh(namespace);
        return false;
    };

    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        finish_profile_catalog_refresh(namespace);
        return false;
    };

    let auth = ProviderAuth::AuthorizationBearer {
        token: api_key,
        label: DEFAULT_API_KEY_NAME.to_string(),
    };
    let previous_fingerprint =
        crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(namespace)
            .map(|cache| models_fingerprint(&cache.models))
            .unwrap_or_default();
    handle.spawn(async move {
        let models_cache = Arc::new(RwLock::new(ModelsCache::default()));
        let result = fetch_models_from_api(
            crate::alphacode_provider_core::shared_http_client(),
            api_base,
            auth,
            models_cache,
            Some(namespace.to_string()),
        )
        .await;
        let succeeded = result.is_ok();
        let error_string = match &result {
            Ok(_) => None,
            Err(e) => Some(format!("{e:#}")),
        };
        match result {
            Ok(models) => {
                let updated = models_fingerprint(&models) != previous_fingerprint;
                if updated {
                    crate::alphacode_base::logging::info(&format!(
                        "Refreshed standard OpenRouter model catalog in background ({}): {} models",
                        context,
                        models.len()
                    ));
                    crate::alphacode_base::bus::Bus::global().publish_models_updated();
                } else {
                    crate::alphacode_base::logging::info(&format!(
                        "Standard OpenRouter model catalog refresh produced no material change ({}): {} models",
                        context,
                        models.len()
                    ));
                }
            }
            Err(error) => crate::alphacode_base::logging::info(&format!(
                "Failed to refresh standard OpenRouter model catalog in background ({}): {}",
                context, error
            )),
        }
        finish_profile_catalog_refresh_with_outcome(namespace, succeeded, error_string.as_deref());
    });

    true
}

impl OpenRouterProvider {
    pub(super) fn model_catalog_refresh_intervals(&self) -> (u64, u64) {
        if openai_compat_base_is_local(&self.api_base) {
            // Loaded local models change during a session; hosted rate limits
            // must not keep the local picker stale for an hour.
            (15, 5)
        } else {
            (
                MODEL_CATALOG_SOFT_REFRESH_SECS,
                MODEL_CATALOG_REFRESH_RETRY_SECS,
            )
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn should_background_refresh_model_catalog(&self, cache_age_secs: u64) -> bool {
        let (refresh_secs, retry_secs) = self.model_catalog_refresh_intervals();
        if cache_age_secs < refresh_secs {
            return false;
        }

        let Some(now) = current_unix_secs() else {
            return false;
        };

        let Ok(state) = self.model_catalog_refresh.lock() else {
            return false;
        };

        if state.in_flight {
            return false;
        }

        state
            .last_attempt_unix
            .map(|last| now.saturating_sub(last) >= retry_secs)
            .unwrap_or(true)
    }
}

impl OpenRouterProvider {
    pub(crate) fn filter_profile_chat_supported_models(&self, models: Vec<String>) -> Vec<String> {
        let Some(profile_id) = self.profile_id.as_deref() else {
            return models;
        };

        models
            .into_iter()
            .filter(|model| {
                crate::alphacode_base::provider_catalog::openai_compatible_profile_model_supports_chat(
                    profile_id, model,
                )
            })
            .collect()
    }
}

impl OpenRouterProvider {
    pub(super) fn model_disk_cache_source_matches(
        &self,
        cache_entry: &crate::alphacode_provider_openrouter::DiskCache,
    ) -> bool {
        let Some(source_api_base) = cache_entry
            .source_api_base
            .as_deref()
            .and_then(normalize_api_base)
        else {
            // Legacy cache files did not record which endpoint produced the
            // catalog. They are acceptable for real OpenRouter catalogs, but
            // not for direct OpenAI-compatible profiles: a process-wide cache
            // namespace can leave an OpenRouter catalog under a profile such as
            // `chutes`, which then makes every picker row look like that direct
            // provider.
            return self.supports_provider_features;
        };

        crate::provider_catalog::compatible_catalog_endpoints_match(
            &source_api_base,
            &self.api_base,
        )
    }
}

impl OpenRouterProvider {
    pub(super) fn begin_background_model_catalog_refresh(&self) -> bool {
        let Some(now) = current_unix_secs() else {
            return false;
        };

        let Ok(mut state) = self.model_catalog_refresh.lock() else {
            return false;
        };

        if state.in_flight {
            return false;
        }

        if let Some(last) = state.last_attempt_unix
            && now.saturating_sub(last) < self.model_catalog_refresh_intervals().1
        {
            return false;
        }

        state.in_flight = true;
        state.last_attempt_unix = Some(now);
        true
    }
}

impl OpenRouterProvider {
    pub(super) fn finish_background_model_catalog_refresh(
        refresh_state: &Arc<Mutex<ModelCatalogRefreshState>>,
    ) {
        if let Ok(mut state) = refresh_state.lock() {
            state.in_flight = false;
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn begin_background_endpoint_refresh(&self, model: &str) -> bool {
        let Some(now) = current_unix_secs() else {
            return false;
        };

        let Ok(mut state) = self.endpoint_refresh.lock() else {
            return false;
        };
        let Ok(mut global_state) = global_endpoint_refresh().lock() else {
            return false;
        };

        if state.in_flight.contains(model) {
            return false;
        }
        if global_state.in_flight.len() >= MAX_BACKGROUND_ENDPOINT_REFRESHES {
            return false;
        }
        if global_state.in_flight.contains(model) {
            return false;
        }

        if let Some(last) = state.last_attempt_unix.get(model)
            && now.saturating_sub(*last) < ENDPOINT_REFRESH_RETRY_SECS
        {
            return false;
        }
        if let Some(last) = global_state.last_attempt_unix.get(model)
            && now.saturating_sub(*last) < ENDPOINT_REFRESH_RETRY_SECS
        {
            return false;
        }

        state.in_flight.insert(model.to_string());
        state.last_attempt_unix.insert(model.to_string(), now);
        global_state.in_flight.insert(model.to_string());
        global_state
            .last_attempt_unix
            .insert(model.to_string(), now);
        true
    }
}

impl OpenRouterProvider {
    pub(super) fn finish_background_endpoint_refresh(
        refresh_state: &Arc<Mutex<EndpointRefreshTracker>>,
        model: &str,
    ) {
        if let Ok(mut state) = refresh_state.lock() {
            state.in_flight.remove(model);
        }
        if let Ok(mut global_state) = global_endpoint_refresh().lock() {
            global_state.in_flight.remove(model);
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn maybe_schedule_endpoint_refresh(
        &self,
        model: &str,
        cache_age_secs: Option<u64>,
        context: &'static str,
        notify_models_updated: bool,
    ) -> bool {
        if !self.supports_provider_features || !self.supports_model_catalog {
            return false;
        }

        if matches!(cache_age_secs, Some(age) if age < ENDPOINTS_CACHE_TTL_SECS) {
            return false;
        }

        if !self.begin_background_endpoint_refresh(model) {
            return false;
        }

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            Self::finish_background_endpoint_refresh(&self.endpoint_refresh, model);
            return false;
        };

        let client = self.client.clone();
        let api_base = self.api_base.clone();
        let auth = self.auth.clone();
        let model_name = model.to_string();
        let refresh_state = Arc::clone(&self.endpoint_refresh);
        let endpoints_cache = Arc::clone(&self.endpoints_cache);
        let previous_fingerprint = self.cached_endpoints_fingerprint(model);

        handle.spawn(async move {
            let provider = OpenRouterProvider {
                client,
                model: Arc::new(RwLock::new(model_name.clone())),
                reasoning_effort: Arc::new(RwLock::new(None)),
                api_base,
                auth,
                supports_provider_features: true,
                supports_model_catalog: true,
                profile_id: None,
                reasoning_effort_support: None,
                max_tokens: None,
                extra_body: None,
                static_models: Vec::new(),
                static_context_limits: HashMap::new(),
                static_image_input_support: HashMap::new(),
                send_openrouter_headers: true,
                models_cache: Arc::new(RwLock::new(ModelsCache::default())),
                model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
                model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
                provider_routing: Arc::new(RwLock::new(ProviderRouting::default())),
                provider_pin: Arc::new(Mutex::new(None)),
                stream_usage_support: Arc::default(),
                endpoints_cache,
                endpoint_refresh: Arc::clone(&refresh_state),
            };

            match provider.fetch_endpoints(&model_name).await {
                Ok(endpoints) => {
                    let updated = endpoints_fingerprint(&endpoints) != previous_fingerprint;
                    if notify_models_updated && updated {
                        crate::alphacode_base::logging::info(&format!(
                            "Refreshed OpenRouter endpoint providers in background ({}): {} via {} providers",
                            context,
                            model_name,
                            endpoints.len()
                        ));
                        crate::alphacode_base::bus::Bus::global().publish_models_updated();
                    } else if updated {
                        crate::alphacode_base::logging::info(&format!(
                            "Refreshed OpenRouter endpoint providers in background without broadcast ({}): {} via {} providers",
                            context,
                            model_name,
                            endpoints.len()
                        ));
                    } else {
                        crate::alphacode_base::logging::info(&format!(
                            "OpenRouter endpoint refresh produced no material change ({}): {}",
                            context, model_name
                        ));
                    }
                }
                Err(error) => crate::alphacode_base::logging::info(&format!(
                    "Failed to refresh OpenRouter endpoint providers in background ({}): {} ({})",
                    context, model_name, error
                )),
            }

            OpenRouterProvider::finish_background_endpoint_refresh(&refresh_state, &model_name);
        });

        true
    }
}

impl OpenRouterProvider {
    pub(super) fn maybe_schedule_model_catalog_refresh(
        &self,
        cache_age_secs: u64,
        context: &'static str,
    ) {
        if !self.should_background_refresh_model_catalog(cache_age_secs)
            || !self.begin_background_model_catalog_refresh()
        {
            return;
        }

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            Self::finish_background_model_catalog_refresh(&self.model_catalog_refresh);
            return;
        };

        let client = self.client.clone();
        let api_base = self.api_base.clone();
        let auth = self.auth.clone();
        let models_cache = Arc::clone(&self.models_cache);
        let refresh_state = Arc::clone(&self.model_catalog_refresh);
        let previous_fingerprint = self.cached_model_catalog_fingerprint();
        let ns = self.foreground_cache_namespace();
        let fetch_lock = Arc::clone(&self.model_fetch_lock);
        let fresh_secs = self.model_catalog_refresh_intervals().0;
        let retry_secs = self.model_catalog_refresh_intervals().1;
        handle.spawn(async move {
            let _fetch_guard = fetch_lock.lock().await;
            // A foreground prefetch may have filled the cache while this
            // background request was waiting. Recheck after acquiring the lock.
            let fresh = models_cache.read().await.cached_at
                .zip(current_unix_secs())
                .is_some_and(|(cached, now)| now.saturating_sub(cached) < fresh_secs);
            let cooling_down = models_cache.read().await.last_failure_at
                .is_some_and(|failed| failed.elapsed().as_secs() < retry_secs);
            if fresh || cooling_down {
                OpenRouterProvider::finish_background_model_catalog_refresh(&refresh_state);
                return;
            }
            match fetch_models_from_api(client, api_base, auth, models_cache, ns).await {
                Ok(models) => {
                    let updated = models_fingerprint(&models) != previous_fingerprint;
                    if updated {
                        crate::alphacode_base::logging::info(&format!(
                            "Refreshed OpenRouter model catalog in background ({}): {} models",
                            context,
                            models.len()
                        ));
                        crate::alphacode_base::bus::Bus::global().publish_models_updated();
                    } else {
                        crate::alphacode_base::logging::info(&format!(
                            "OpenRouter model catalog refresh produced no material change ({}): {} models",
                            context,
                            models.len()
                        ));
                    }
                }
                Err(e) => crate::alphacode_base::logging::info(&format!(
                    "Failed to refresh OpenRouter model catalog in background ({}): {}",
                    context, e
                )),
            }
            OpenRouterProvider::finish_background_model_catalog_refresh(&refresh_state);
        });
    }
}

impl OpenRouterProvider {
    pub fn maybe_schedule_endpoint_refresh_for_display(
        &self,
        model: &str,
        cache_age_secs: Option<u64>,
        context: &'static str,
    ) -> bool {
        self.maybe_schedule_endpoint_refresh(model, cache_age_secs, context, false)
    }
}

impl OpenRouterProvider {
    pub(super) fn cached_model_catalog_fingerprint(&self) -> String {
        if let Ok(cache) = self.models_cache.try_read()
            && cache.fetched
        {
            return models_fingerprint(&cache.models);
        }
        if let Some(cache_entry) = self.load_usable_model_disk_cache_entry() {
            return models_fingerprint(&cache_entry.models);
        }
        String::new()
    }
}

impl OpenRouterProvider {
    pub(crate) fn cached_live_model_ids_for_display(&self) -> Option<HashSet<String>> {
        if let Ok(cache) = self.models_cache.try_read()
            && cache.fetched
            && !cache.models.is_empty()
        {
            return Some(cache.models.iter().map(|model| model.id.clone()).collect());
        }

        self.load_usable_model_disk_cache_entry().and_then(|entry| {
            if entry.models.is_empty() {
                None
            } else {
                Some(entry.models.into_iter().map(|model| model.id).collect())
            }
        })
    }
}

impl OpenRouterProvider {
    pub(super) fn cached_endpoints_fingerprint(&self, model: &str) -> String {
        if let Some(endpoints) = load_endpoints_disk_cache(model) {
            return endpoints_fingerprint(&endpoints);
        }
        if let Ok(cache) = self.endpoints_cache.try_read()
            && let Some((_, endpoints)) = cache.get(model)
        {
            return endpoints_fingerprint(endpoints);
        }
        String::new()
    }
}
