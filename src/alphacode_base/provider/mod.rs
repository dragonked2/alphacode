mod accessors;
mod account_failover;
pub mod activation;
pub mod alphacode;
pub mod anthropic;
pub mod antigravity;
pub mod bedrock;
mod catalog_routes;
pub mod catalog_scheduler;
pub mod claude;
pub mod copilot;
pub mod cursor;
mod dispatch;
pub mod external;
mod failover;
mod fingerprint;
pub mod gemini;
mod image_clamp;
pub mod models;
mod multi_provider;
pub mod openai;
pub mod openai_request;
pub mod openrouter;
pub mod pricing;
mod registry;
mod route_builders;
mod routing;
mod selection;
mod startup;
mod state;
mod stream_timeout;

use crate::auth;
use crate::message::{Message, ToolDefinition};
use account_failover::{
    account_usage_probe, active_account_label_for_provider, maybe_annotate_limit_summary,
    same_provider_account_candidates, same_provider_account_failover_enabled,
    set_account_override_for_provider,
};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use registry::ProviderRegistry;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

pub use crate::alphacode_provider_core::attempt_tracker;
pub use crate::alphacode_provider_core::cli_provider_arg_for_session_key;
pub use crate::alphacode_provider_core::{
    ALL_CLAUDE_MODELS, ALL_OPENAI_MODELS, ALPHACODE_USER_AGENT, CHATGPT_WEB_MODEL,
    CHEAPNESS_REFERENCE_INPUT_TOKENS, CHEAPNESS_REFERENCE_OUTPUT_TOKENS, CredentialMode,
    DEFAULT_CONTEXT_LIMIT, EventStream, ModelCapabilities, ModelCatalogRefreshSummary, ModelRoute,
    ModelRouteApiMethod, NativeCompactionResult, NativeToolResult, NativeToolResultSender,
    PremiumMode, Provider, RouteBillingKind, RouteCheapnessEstimate, RouteCostConfidence,
    RouteCostSource, RouteSelection, RuntimeKey, dedupe_model_routes,
    explicit_model_provider_prefix, fresh_transport_client, model_name_for_provider,
    normalize_copilot_model_name, provider_from_model_key, shared_http_client,
    summarize_model_catalog_refresh,
};
pub use crate::alphacode_provider_core::{
    FailoverDecision, ProviderFailoverPrompt, classify_failover_error_message,
    parse_failover_prompt_message,
};
pub use crate::alphacode_provider_core::{
    FallbackPickOptions, error_looks_like_credential_failure, model_route_provider_labels_match,
    normalize_model_route_provider_label, pick_auto_route, pick_next_fallback_route,
    pick_next_fallback_route_with_options,
};
pub use catalog_routes::{
    append_simplified_anthropic_model_routes, remote_current_openai_compatible_route_for_model,
    remote_model_is_server_copilot_only, remote_model_routes_fallback,
    remote_model_routes_lightweight_fallback, remote_model_should_offer_copilot_route,
    remote_openai_compatible_route_for_model, remote_provider_hints_for_model,
    simplified_model_routes_for_picker,
};
pub use route_builders::{
    build_anthropic_oauth_route, build_chatgpt_web_route, build_copilot_route,
    build_openai_api_key_route, build_openai_oauth_route, build_openrouter_auto_route,
    build_openrouter_endpoint_route, build_openrouter_fallback_provider_route,
    is_listable_model_name, listable_model_names_from_routes, openrouter_catalog_model_id,
};
pub(crate) use routing::{
    anthropic_api_key_route_availability, anthropic_oauth_route_availability,
};

/// Process-wide handle to the live agent provider.
///
/// The memory sidecar ([`crate::sidecar::Sidecar`]) needs to make small,
/// cheap model calls (rerank / relevance / extraction). It has dedicated fast
/// paths for OpenAI (codex-spark) and Claude (haiku) OAuth, but alphacode also runs
/// on Copilot, Antigravity, Gemini, Cursor, Bedrock, and OpenRouter. For those
/// providers there is no standalone sidecar HTTP client, so the sidecar falls
/// back to *this* handle and dispatches through the already-working
/// [`Provider::complete_simple`] path. `Server::new` registers the active
/// provider here at startup.
static ACTIVE_PROVIDER: RwLock<Option<Arc<dyn Provider>>> = RwLock::new(None);

/// Register the live agent provider so background helpers (memory sidecar) can
/// reach whatever provider the user is actually running on. Safe to call more
/// than once; the most recent registration wins.
pub fn set_active_provider(provider: Arc<dyn Provider>) {
    *ACTIVE_PROVIDER
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(provider);
}

/// Fetch the registered active provider, if any. Returns a forked handle so the
/// caller gets an independent provider instance (per the [`Provider::fork`]
/// contract) that will not interfere with the main agent's model selection.
pub fn active_provider_fork() -> Option<Arc<dyn Provider>> {
    ACTIVE_PROVIDER
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|p| p.fork())
}

/// Provider-agnostic streaming idle-timeout budgets. See
/// [`stream_timeout`] for the base budget and the reasoning-effort scaling that
/// keeps long silent thinks from looking like dead connections (issue #434).
pub use stream_timeout::{
    MAX_STREAM_IDLE_TIMEOUT_MULTIPLIER, max_stream_idle_timeout, stream_idle_timeout,
    stream_idle_timeout_for_effort, stream_idle_timeout_multiplier_for_effort,
};

/// Whether reasoning deltas should be persisted in session history for later
/// provider context reconstruction.
///
/// Display is controlled separately by `display.show_thinking`. Persist only
/// when a provider request builder can safely send the stored block back in
/// the provider-native shape. Anthropic is included only because we preserve
/// its thinking signatures in `ContentBlock::AnthropicThinking`.
pub fn stores_reasoning_content_for_context(provider_name: &str) -> bool {
    if !crate::config::config().provider.preserve_reasoning_context {
        return false;
    }
    matches!(
        provider_name.to_ascii_lowercase().as_str(),
        "openrouter" | "anthropic" | "openai"
    )
}

// Keep inactive direct profiles on the same 60-minute soft-refresh cadence as
// the active OpenRouter/OpenAI-compatible runtime. We continue serving the
// cached routes immediately while a background refresh updates the catalog.
//
// Increased from 15min to 60min: free-tier providers (GMI Cloud, OpenRouter
// free) have very tight rate limits, and the old 15min interval caused the
// background catalog sweeper alone to consume a significant portion of the
// rate-limit budget just on /models calls. 60min still catches new models
// within a reasonable window while cutting background request volume by 75%.
pub(crate) const OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS: u64 = 60 * 60;

fn openai_compatible_profile_catalog_cache_is_stale(
    profile_id: &str,
    cached_at: u64,
    now: u64,
) -> bool {
    // Local model servers can have models loaded/unloaded while Alphacode is
    // running. Keep their picker catalog near-live while preserving the lower
    // request cadence used for hosted compatible APIs.
    let is_local_endpoint = crate::provider_catalog::openai_compatible_profile_by_id(profile_id)
        .map(crate::provider_catalog::resolve_openai_compatible_profile)
        .is_some_and(|profile| {
            crate::provider_catalog::openai_compat_base_is_local(&profile.api_base)
        });
    let refresh_secs = if is_local_endpoint {
        15
    } else {
        OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS
    };
    now.saturating_sub(cached_at) >= refresh_secs
}

pub(crate) fn cached_live_models_for_openai_compatible_profile(
    resolved: &crate::provider_catalog::ResolvedOpenAiCompatibleProfile,
) -> Option<(Vec<String>, bool)> {
    if resolved.id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID {
        return None;
    }
    let cache = crate::provider_catalog::cached_catalog_for_resolved_compatible_profile(resolved)?;
    let cache_is_stale = crate::alphacode_provider_openrouter::current_unix_secs()
        .map(|now| {
            openai_compatible_profile_catalog_cache_is_stale(&resolved.id, cache.cached_at, now)
        })
        .unwrap_or(false);

    let models = cache
        .models
        .into_iter()
        .map(|model| model.id.trim().to_string())
        .filter(|model| !model.is_empty())
        .collect::<Vec<_>>();
    if models.is_empty() {
        None
    } else {
        Some((models, cache_is_stale))
    }
}

fn direct_openai_compatible_profile_routes(
    profile: crate::provider_catalog::OpenAiCompatibleProfile,
) -> Vec<ModelRoute> {
    let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
    let static_models = crate::provider_catalog::openai_compatible_profile_static_models(profile);
    // Pure read: the catalog scheduler owns refresh cadence, so rendering
    // routes cannot fan out HTTP requests.
    let (mut models, from_live_catalog) = if let Some((models, _cache_is_stale)) =
        cached_live_models_for_openai_compatible_profile(&resolved)
    {
        (models, true)
    } else {
        let mut models = static_models;
        if models.is_empty()
            && let Some(default_model) = resolved.default_model.as_ref()
            && !default_model.trim().is_empty()
        {
            models.push(default_model.trim().to_string());
        }
        (models, false)
    };

    let provider = resolved.display_name.clone();
    let api_method = format!("openai-compatible:{}", resolved.id);
    let display_base = crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
        &resolved.id,
        &resolved.api_base,
    );
    let detail = if from_live_catalog {
        display_base.clone()
    } else if resolved.api_base.trim().is_empty() {
        "fallback: static provider model list".to_string()
    } else {
        format!("{}; fallback: static provider model list", display_base)
    };

    let mut routes = Vec::new();
    for model in models.drain(..) {
        if !is_listable_model_name(&model)
            || !crate::provider_catalog::openai_compatible_profile_model_supports_chat(
                &resolved.id,
                &model,
            )
            || routes.iter().any(|route: &ModelRoute| route.model == model)
        {
            continue;
        }

        // The keyless bundled gateway is genuinely zero-priced, but it has no
        // `models.dev` row, so the generic pricing lookup returns `None`. An
        // unknown price sorts last in `pick_auto_route`, which is why `swarm`
        // `auto` never chose it. Ask the pricing layer for the explicit zero
        // estimate instead of hardcoding `None`.
        let cheapness = pricing::cheapness_for_route(&model, &provider, &api_method);
        routes.push(ModelRoute {
            model,
            provider: provider.clone(),
            api_method: api_method.clone(),
            available: true,
            detail: detail.clone(),
            cheapness,
        });
    }

    // Keep a connected local provider visible while its first live catalog
    // request is in flight (or when the server reports an empty catalog). The
    // placeholder is unavailable, so it cannot be selected as a fake model.
    if routes.is_empty() && crate::provider_catalog::openai_compat_base_is_local(&resolved.api_base)
    {
        routes.push(ModelRoute {
            model: format!("{} models (loading)", resolved.display_name),
            provider,
            api_method,
            available: false,
            detail: crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL.to_string(),
            cheapness: None,
        });
    }

    routes
}

fn standard_openrouter_profile_configured() -> bool {
    crate::provider_catalog::load_env_value_from_env_or_config(
        "OPENROUTER_API_KEY",
        "openrouter.env",
    )
    .is_some()
}

fn configured_standard_openrouter_profile_routes() -> Vec<ModelRoute> {
    let Some(cache) =
        crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace("openrouter")
    else {
        return Vec::new();
    };

    let source_matches_openrouter = cache
        .source_api_base
        .as_deref()
        .and_then(crate::provider_catalog::normalize_api_base)
        .map(|base| base.contains("openrouter.ai"))
        .unwrap_or(false);
    if !source_matches_openrouter {
        return Vec::new();
    }

    let available = standard_openrouter_profile_configured();
    cache
        .models
        .into_iter()
        .map(|model| model.id.trim().to_string())
        .filter(|model| is_listable_model_name(model))
        .map(|model| build_openrouter_auto_route(&model, available, String::new()))
        .collect()
}

pub fn set_model_with_auth_refresh(provider: &dyn Provider, model: &str) -> Result<()> {
    match provider.set_model(model) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            let first_message = first_err.to_string();
            crate::logging::auth_event(
                "auth_changed_retry_after_set_model_failure",
                provider.name(),
                &[("reason", first_message.as_str())],
            );
            // Use the preserve-current-provider variant: this is a retry for an
            // already-open session, so refreshing auth from disk must NOT swap a
            // user-defined named OpenAI-compatible profile slot for a generic
            // OpenRouter runtime (which would lose `profile_id` and re-introduce
            // the `<profile>:<model>` prefix on the wire). See #408.
            provider.on_auth_changed_preserve_current_provider();
            provider.set_model(model).map_err(|second_err| {
                anyhow::anyhow!(
                    "{} (retried after reloading auth from disk: {})",
                    first_message,
                    second_err
                )
            })
        }
    }
}

use self::dispatch::CompletionMode;
pub use self::models::{
    AccountModelAvailability, AccountModelAvailabilityState, AnthropicModelCatalog,
    ModelCatalogHttpStatus, OpenAIModelCatalog, begin_anthropic_model_catalog_refresh,
    begin_openai_model_catalog_refresh, cached_anthropic_model_ids, cached_openai_model_ids,
    cached_openai_reasoning_efforts, clear_all_model_unavailability_for_account,
    clear_all_provider_unavailability_for_account, clear_model_unavailable_for_account,
    clear_provider_unavailable_for_account, context_limit_for_model,
    context_limit_for_model_with_provider, fetch_anthropic_model_catalog,
    fetch_anthropic_model_catalog_oauth, fetch_openai_api_key_model_catalog,
    fetch_openai_context_limits, fetch_openai_model_catalog,
    finish_anthropic_model_catalog_refresh_for_scope, finish_openai_model_catalog_refresh,
    format_account_model_availability_detail, get_best_available_openai_model,
    is_model_available_for_account, known_anthropic_model_ids, known_openai_model_ids,
    model_availability_for_account, model_unavailability_detail_for_account,
    note_openai_model_catalog_refresh_attempt, openai_platform_api_key_configured,
    persist_anthropic_model_catalog, persist_openai_model_catalog, populate_account_models,
    populate_anthropic_models, populate_context_limits, populate_context_limits_from_config,
    populate_context_limits_from_config_value, provider_for_model, provider_for_model_with_hint,
    provider_unavailability_detail_for_account, record_model_unavailable_for_account,
    record_provider_unavailable_for_account, refresh_openai_model_catalog_in_background,
    resolve_model_capabilities, should_refresh_anthropic_model_catalog,
    should_refresh_openai_model_catalog,
};
pub use self::selection::DefaultModelSelection;
use self::selection::{ActiveProvider, ProviderAvailability};
use self::state::ProviderState;
pub use self::state::{ProviderModelSelectionSource, ProviderRuntimeState, ProviderStateEvent};

/// MultiProvider wraps multiple providers and allows seamless model switching
pub struct MultiProvider {
    /// Claude Code CLI provider
    claude: RwLock<Option<Arc<dyn Provider>>>,
    /// Direct Anthropic API provider (no Python dependency)
    anthropic: RwLock<Option<Arc<dyn Provider>>>,
    openai: RwLock<Option<Arc<dyn Provider>>>,
    /// GitHub Copilot API provider (direct API, hot-swappable after login).
    /// Held as `dyn Provider`: the concrete runtime lives downstream in
    /// `alphacode-provider-copilot-runtime` and is instantiated through
    /// `external::instantiate_external_provider`.
    copilot_api: RwLock<Option<Arc<dyn Provider>>>,
    /// Antigravity provider (direct HTTPS, hot-swappable after login). Held as
    /// `dyn Provider`: the concrete runtime lives downstream in
    /// `alphacode-provider-antigravity-runtime` and is instantiated through
    /// `external::instantiate_external_provider`.
    antigravity: RwLock<Option<Arc<dyn Provider>>>,
    /// Gemini provider (hot-swappable after login). Held as `dyn Provider`:
    /// the concrete runtime lives downstream in `alphacode-provider-gemini-runtime`
    /// and is instantiated through `external::instantiate_external_provider`.
    gemini: RwLock<Option<Arc<dyn Provider>>>,
    /// Cursor provider (native/direct API, hot-swappable after login). Held as
    /// `dyn Provider`: the concrete runtime lives downstream in
    /// `alphacode-provider-cursor-runtime` and is instantiated through
    /// `external::instantiate_external_provider`.
    cursor: RwLock<Option<Arc<dyn Provider>>>,
    /// AWS Bedrock provider (native Converse/ConverseStream, IAM/SigV4)
    bedrock: RwLock<Option<Arc<bedrock::BedrockProvider>>>,
    /// OpenRouter API provider
    openrouter: RwLock<Option<Arc<dyn Provider>>>,
    /// Muse.ai stateful remote-agent provider.
    muse: RwLock<Option<Arc<dyn Provider>>>,
    /// Direct OpenAI-compatible runtimes keyed by profile id.
    ///
    /// These use the same wire protocol implementation as OpenRouter, but must
    /// not occupy the real OpenRouter slot. Keeping them separate prevents a
    /// compatible endpoint selection from corrupting later OpenRouter model
    /// switches, catalog display, or auth refresh handling.
    openai_compatible_profiles: RwLock<HashMap<String, Arc<dyn Provider>>>,
    active_openai_compatible_profile: RwLock<Option<String>>,
    active: RwLock<ActiveProvider>,
    /// Use Claude CLI instead of direct API (legacy mode)
    use_claude_cli: bool,
    /// Notifications generated during provider/account auto-selection.
    /// The TUI should drain and display these on session start.
    startup_notices: RwLock<Vec<String>>,
    /// CLI/environment selection to use when creating fresh sessions. This is
    /// only an initial preference and never restricts later model switches.
    initial_provider: Option<ActiveProvider>,
    /// Short-TTL memo for the full route-catalog build.
    ///
    /// Building the catalog is expensive (per-route pricing lookups, endpoint
    /// cache reads, credential probes) and the shared server rebuilds it for
    /// every connection whenever a `ModelsUpdated` bus event fans out. During
    /// a burst of client spawns that multiplied into hundreds of builds within
    /// a couple of seconds, saturating every core. The memo collapses those
    /// into one build per TTL window; auth/model changes invalidate it
    /// explicitly so pickers never see stale routes after a switch.
    routes_memo: Mutex<Option<Arc<RoutesMemoEntry>>>,
    /// Number of model-catalog prefetches launched by the latest auth refresh.
    /// Shared by forks so the server can wait for real work rather than sleeping
    /// through a fixed quiet period after login.
    post_auth_refreshes_pending: Arc<std::sync::atomic::AtomicUsize>,
}

/// Memoized route catalog with the inputs that decide its freshness: build
/// time (short TTL), the auth generation at build time (bumped by
/// `AuthStatus::invalidate_cache()` on login/logout/credential edits), and the
/// catalog generation (bumped by prefetch/refresh completions).
#[derive(Clone)]
struct RoutesMemoEntry {
    built_at: std::time::Instant,
    auth_generation: u64,
    catalog_generation: u64,
    routes: Vec<ModelRoute>,
    /// `listable_model_names_from_routes(&routes)`, cached because the
    /// non-chat-model heuristic string-scans every route name and callers
    /// (catalog snapshots) ask for names and routes together.
    listable_models: Vec<String>,
}

/// Process-wide route-catalog memo shared across `MultiProvider` instances.
///
/// The shared server forks one `MultiProvider` per client connection, so a
/// per-instance memo cannot deduplicate the builds triggered by a burst of
/// simultaneous client spawns: every fresh fork still built its own catalog.
/// Catalog content is derived almost entirely from process-global state
/// (credential files, disk caches, config), so identical forks can share one
/// build. Instance-specific inputs (active provider/model/profile) are folded
/// into the memo key; anything not captured is bounded by the short TTL and
/// the auth/catalog generations.
static GLOBAL_ROUTES_MEMO: LazyLock<Mutex<HashMap<String, Arc<RoutesMemoEntry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Single-flight guard for catalog builds. During a client connect burst every
/// connection calls `model_routes()` at nearly the same instant; without this
/// they all miss the still-empty memo and build the same catalog in parallel
/// (a thundering herd that pegs every core). Holding this lock across the
/// build makes followers block (sleep, not spin) until the leader publishes
/// its result, which they then serve from the shared memo.
static GLOBAL_ROUTES_BUILD_LOCK: Mutex<()> = Mutex::new(());

/// Bumped whenever provider catalogs change out-of-band (prefetch completion,
/// forced catalog refresh, auth changes). Invalidates every shared memo entry.
static CATALOG_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn catalog_generation() -> u64 {
    CATALOG_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Invalidate every memoized route catalog in the process.
///
/// Called when provider catalogs change out-of-band (background catalog
/// refresh completion, auth changes). This is what keeps the route memo TTL a
/// backstop rather than the mechanism: a completed refresh is reflected on the
/// next render instead of waiting for the memo to expire.
pub fn bump_catalog_generation() {
    CATALOG_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

impl MultiProvider {
    /// Drop this instance's route-catalog memo. Use for changes that are
    /// captured by [`Self::routes_memo_key`] (model/provider/profile switches):
    /// the shared memo stays valid because those instances key differently.
    fn invalidate_routes_memo(&self) {
        if let Ok(mut memo) = self.routes_memo.lock() {
            *memo = None;
        }
    }

    /// Drop every memoized catalog in the process. Use for changes that alter
    /// catalog *content* beyond the memo key: credential changes and catalog
    /// prefetch/refresh completions. Deliberately not called from set_model /
    /// set_active_provider, which run once per shared-server fork during
    /// connect bursts and would otherwise defeat the shared memo.
    fn invalidate_routes_memo_globally(&self) {
        self.invalidate_routes_memo();
        CATALOG_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Key identifying the instance-specific state that feeds the route
    /// catalog. Two `MultiProvider` instances with equal keys (given equal
    /// auth/catalog generations) produce equivalent catalogs, so shared-server
    /// forks can reuse one build. The current model matters because the active
    /// OpenRouter model gets priority endpoint-refresh scheduling and detail
    /// annotations in the catalog; the configured-provider bitmap matters
    /// because each configured runtime contributes its own route family.
    fn routes_memo_key(&self) -> String {
        let active = self.active_provider();
        let credential_mode = self.credential_mode();
        let profile = self
            .active_openai_compatible_profile
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_default();
        let mut compat_profiles: Vec<String> = self
            .openai_compatible_profiles
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect();
        compat_profiles.sort();
        let configured = [
            ("cl", self.claude_provider().is_some()),
            ("an", self.anthropic_provider().is_some()),
            ("oa", self.openai_provider().is_some()),
            ("co", self.copilot_provider().is_some()),
            ("ag", self.antigravity_provider().is_some()),
            ("ge", self.gemini_provider().is_some()),
            ("cu", self.cursor_provider().is_some()),
            ("be", self.bedrock_provider().is_some()),
            ("mu", self.muse_provider().is_some()),
            ("or", self.openrouter_provider().is_some()),
        ]
        .iter()
        .filter(|(_, present)| *present)
        .map(|(tag, _)| *tag)
        .collect::<Vec<_>>()
        .join(",");
        format!(
            "{}|{}|{}|{:?}|{}|{}|{}|{}",
            // Scope by home so sandboxes (tests, ALPHACODE_HOME switches) never
            // share catalogs that were built from different credential files.
            std::env::var("ALPHACODE_HOME").unwrap_or_default(),
            Self::provider_key(active),
            self.model(),
            credential_mode,
            profile,
            self.use_claude_cli,
            configured,
            compat_profiles.join(","),
        )
    }

    /// Return a fresh memoized catalog entry (routes + listable model names),
    /// building it at most once per TTL window per catalog-relevant state.
    ///
    /// Freshness is keyed on a short TTL plus the auth and catalog
    /// generations. Lookup order: this instance's memo, the process-wide
    /// shared memo (so shared-server forks reuse one build), then a
    /// single-flight build that followers wait on instead of duplicating.
    fn fresh_routes_memo_entry(&self) -> Arc<RoutesMemoEntry> {
        // Backstop only: invalidation is event-driven via auth/catalog
        // generations, so a completed refresh shows up on the next render.
        const ROUTES_MEMO_TTL: std::time::Duration = std::time::Duration::from_secs(300);

        // Rendering no longer schedules catalog I/O; the sweeper does.
        catalog_scheduler::ensure_started();

        let auth_generation = pricing::auth_pricing_generation();
        let catalog_gen = catalog_generation();
        let fresh = |entry: &RoutesMemoEntry| {
            entry.auth_generation == auth_generation
                && entry.catalog_generation == catalog_gen
                && entry.built_at.elapsed() < ROUTES_MEMO_TTL
        };

        // Fast path: this instance already built (or copied) a fresh catalog.
        if let Ok(memo) = self.routes_memo.lock()
            && let Some(entry) = memo.as_ref()
            && fresh(entry)
        {
            return entry.clone();
        }

        // Shared path: another instance with the same catalog-relevant state
        // (typically a fresh fork on the shared server) built one already.
        let shared_key = self.routes_memo_key();
        let try_shared = || -> Option<Arc<RoutesMemoEntry>> {
            let shared = GLOBAL_ROUTES_MEMO.lock().ok()?;
            let entry = shared.get(&shared_key)?;
            if !fresh(entry) {
                return None;
            }
            let entry = entry.clone();
            if let Ok(mut memo) = self.routes_memo.lock() {
                *memo = Some(entry.clone());
            }
            Some(entry)
        };
        if let Some(entry) = try_shared() {
            return entry;
        }

        // Single-flight: serialize builds so a connect burst produces one
        // build and N-1 memo hits instead of N parallel builds.
        let _build_guard = GLOBAL_ROUTES_BUILD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Re-check after acquiring the lock: the leader that held it may have
        // just published exactly the entry this instance needs.
        if let Some(entry) = try_shared() {
            return entry;
        }

        let routes = catalog_routes::multiprovider_model_routes(self);
        let entry = Arc::new(RoutesMemoEntry {
            built_at: std::time::Instant::now(),
            auth_generation,
            catalog_generation: catalog_gen,
            listable_models: listable_model_names_from_routes(&routes),
            routes,
        });
        if let Ok(mut memo) = self.routes_memo.lock() {
            *memo = Some(entry.clone());
        }
        if let Ok(mut shared) = GLOBAL_ROUTES_MEMO.lock() {
            // Tiny keyspace (active provider + model + profile); prune stale
            // entries opportunistically so it cannot grow unbounded.
            shared.retain(|_, existing| fresh(existing));
            shared.insert(shared_key, entry.clone());
        }
        entry
    }

    #[cfg(test)]
    fn same_provider_account_candidates(provider: ActiveProvider) -> Vec<String> {
        account_failover::same_provider_account_candidates(provider)
    }

    async fn complete_with_failover(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        mode: CompletionMode<'_>,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.spawn_anthropic_catalog_refresh_if_needed();
        self.spawn_openai_catalog_refresh_if_needed();

        // Downscale any images whose pixel dimensions exceed provider per-image
        // limits before they reach the wire. Resuming a session with >20 large
        // screenshots otherwise trips Anthropic's many-image 2000px cap and the
        // whole turn is rejected (#381). Only clones when a clamp is required.
        let clamped_messages = image_clamp::clamp_outbound_images(messages);
        let messages: &[Message] = clamped_messages.as_deref().unwrap_or(messages);

        let active = self.active_provider();
        let sequence = Self::fallback_sequence(active);
        let mut notes: Vec<String> = Vec::new();
        let mut failover_reason: Option<String> = None;

        for candidate in sequence {
            let label = Self::provider_label(candidate);
            let key = Self::provider_key(candidate);

            if candidate != active && failover_reason.is_some() {
                // The estimate is only consumed by the failover error message,
                // which is built when a failover is *already* failing. It
                // serializes the entire message array and tool schema set, so
                // computing it eagerly meant paying a second full
                // serialization of the request on every call for a value used
                // almost never. Compute it here, in the branch that needs it.
                let (estimated_input_chars, estimated_input_tokens) =
                    Self::estimate_request_input(messages, tools, mode);
                let prompt = self.build_failover_prompt(
                    active,
                    candidate,
                    failover_reason
                        .clone()
                        .unwrap_or_else(|| "provider unavailable".to_string()),
                    estimated_input_chars,
                    estimated_input_tokens,
                );
                return Err(anyhow::anyhow!(prompt.to_error_message()));
            }

            if !self.provider_is_configured(candidate) {
                let note = format!("{}: not configured", label);
                if candidate == active {
                    crate::logging::warn(&format!(
                        "Failover{}: skipping active provider {} (not configured)",
                        mode.log_suffix(),
                        label
                    ));
                }
                notes.push(note);
                continue;
            }

            if let Some(detail) = provider_unavailability_detail_for_account(key) {
                let note = format!("{}: {}", label, detail);
                if candidate == active {
                    crate::logging::warn(&format!(
                        "Failover{}: skipping active provider {} - {}",
                        mode.log_suffix(),
                        label,
                        detail
                    ));
                    failover_reason = Some(detail.clone());
                }
                notes.push(note);
                continue;
            }

            if let Some(reason) = self.provider_precheck_unavailable_reason(candidate) {
                let note = format!("{}: {}", label, reason);
                if candidate == active {
                    crate::logging::warn(&format!(
                        "Failover{}: skipping active provider {} - {}",
                        mode.log_suffix(),
                        label,
                        reason
                    ));
                    failover_reason = Some(reason.clone());
                }
                notes.push(note);
                record_provider_unavailable_for_account(key, &reason);
                continue;
            }

            let attempt = match mode {
                CompletionMode::Unified { system } => {
                    self.complete_on_provider(candidate, messages, tools, system, resume_session_id)
                        .await
                }
                CompletionMode::Split {
                    system_static,
                    system_dynamic,
                } => {
                    self.complete_split_on_provider(
                        candidate,
                        messages,
                        tools,
                        system_static,
                        system_dynamic,
                        resume_session_id,
                    )
                    .await
                }
            };

            match attempt {
                Ok(stream) => {
                    clear_provider_unavailable_for_account(key);
                    self.record_provider_activity(candidate);
                    if candidate != active {
                        self.set_active_provider(candidate);
                        let from_label = Self::provider_label(active);
                        let to_label = Self::provider_label(candidate);
                        crate::logging::info(&format!(
                            "{}: switched from {} to {}",
                            mode.switch_log_prefix(),
                            from_label,
                            to_label
                        ));
                        self.startup_notices
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(format!(
                                "⚡ Auto-fallback: {} unavailable, switched to {}",
                                from_label, to_label
                            ));
                    }
                    return Ok(stream);
                }
                Err(err) => {
                    let summary =
                        maybe_annotate_limit_summary(candidate, Self::summarize_error(&err));
                    let decision = Self::classify_failover_error(&err);
                    crate::logging::info(&format!(
                        "Provider {} failed{}: {} (failover={} decision={})",
                        label,
                        mode.log_suffix(),
                        summary,
                        decision.should_failover(),
                        decision.as_str()
                    ));
                    notes.push(format!("{}: {}", label, summary));
                    if decision.should_failover() {
                        if decision.should_mark_provider_unavailable() {
                            record_provider_unavailable_for_account(key, &summary);
                        }
                        if candidate == active
                            && let Some(stream) = self
                                .try_same_provider_account_failover(
                                    candidate, messages, tools, mode, &summary, &mut notes,
                                )
                                .await?
                        {
                            return Ok(stream);
                        }
                        if candidate == active {
                            failover_reason = Some(summary);
                        }
                    } else {
                        return Err(err);
                    }
                }
            }
        }

        Err(self.no_provider_available_error(&notes))
    }

    /// Record which login/credential just served a request in the
    /// cross-provider activity ledger (drives `/usage` recency sorting).
    /// Spawned off-thread: the ledger does file IO and a request was already
    /// accepted, so this must never block or fail the completion path.
    fn record_provider_activity(&self, provider: ActiveProvider) {
        let source_key = self.activity_source_key(provider);
        tokio::task::spawn_blocking(move || {
            crate::provider_activity::record_use(&source_key);
        });
    }

    /// Ledger source key for the credential `provider` will use right now.
    /// Mirrors `active_resolved_credential` for the dual-auth providers and
    /// the runtime profile resolution for the OpenRouter slot, but resolves
    /// against the *passed* provider so failover candidates attribute
    /// correctly even before `set_active_provider` runs.
    fn activity_source_key(&self, provider: ActiveProvider) -> String {
        match provider {
            ActiveProvider::Claude => {
                let uses_api_key = self
                    .anthropic_provider()
                    .map(|anthropic| match anthropic.credential_mode() {
                        anthropic::AnthropicCredentialMode::ApiKey => true,
                        anthropic::AnthropicCredentialMode::OAuth => false,
                        anthropic::AnthropicCredentialMode::Auto => {
                            crate::alphacode_base::auth::claude::load_credentials().is_err()
                        }
                    })
                    .unwrap_or(false);
                if uses_api_key {
                    "claude:api-key".to_string()
                } else {
                    let label = crate::alphacode_base::auth::claude::active_account_label()
                        .unwrap_or_else(|| "default".to_string());
                    format!("claude:oauth:{}", label)
                }
            }
            ActiveProvider::OpenAI => {
                let uses_api_key = self
                    .openai_provider()
                    .map(|openai| match openai.credential_mode() {
                        openai::OpenAICredentialMode::ApiKey => true,
                        openai::OpenAICredentialMode::OAuth => false,
                        openai::OpenAICredentialMode::Auto => {
                            crate::alphacode_base::auth::codex::load_oauth_credentials().is_err()
                        }
                    })
                    .unwrap_or(false);
                if uses_api_key {
                    "openai:api-key".to_string()
                } else {
                    let label = crate::alphacode_base::auth::codex::active_account_label()
                        .unwrap_or_else(|| "default".to_string());
                    format!("openai:oauth:{}", label)
                }
            }
            ActiveProvider::OpenRouter => {
                // The OpenRouter slot multiplexes the public aggregator, the
                // alphacode subscription, and direct OpenAI-compatible profiles.
                let label = self
                    .active_openrouter_execution_provider()
                    .map(|execution| execution.runtime_display_name())
                    .unwrap_or_else(|| "OpenRouter".to_string());
                let runtime = std::env::var("ALPHACODE_RUNTIME_PROVIDER").ok();
                crate::provider_activity::source_key_for_provider_label(&label, runtime.as_deref())
            }
            other => Self::provider_key(other).to_string(),
        }
    }

    fn openai_compatible_model_prefix(
        model: &str,
    ) -> Option<(crate::provider_catalog::OpenAiCompatibleProfile, &str)> {
        let (prefix, rest) = model.split_once(':')?;
        if explicit_model_provider_prefix(model).is_some() {
            return None;
        }
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }

        let profile = crate::provider_catalog::openai_compatible_profile_by_id(prefix)?;
        Some((profile, rest))
    }

    /// Resolve exact IDs from connected catalogs before guessing a provider
    /// from the model's name. Prefer the active route when catalogs overlap.
    fn connected_catalog_model_request(&self, model: &str) -> Option<String> {
        let active_profile_id = ProviderRegistry::new(self).active_compatible_profile_id();
        let active_method = active_profile_id.map(|id| format!("openai-compatible:{id}"));
        let catalog = self.fresh_routes_memo_entry();
        let mut candidates: Vec<_> = catalog
            .routes
            .iter()
            .filter(|route| route.available && route.model == model)
            .collect();
        candidates.sort_by_key(|route| {
            let active = active_method.as_deref().map_or_else(
                || {
                    crate::alphacode_provider_core::model_route_provider_labels_related(
                        &route.provider,
                        self.name(),
                    )
                },
                |method| route.api_method == method,
            );
            (
                !active,
                route
                    .detail
                    .contains("fallback: static provider model list"),
            )
        });
        candidates.into_iter().find_map(|route| {
            let request =
                Self::model_switch_request_for_session_route(model, None, Some(&route.api_method));
            // Placeholder routes cannot resolve a provider; avoid recursion.
            (request != model).then_some(request)
        })
    }

    /// Parse a `<name>:<model>` spec whose prefix is a user-defined named
    /// provider profile from config (`[providers.<name>]`). Built-in provider
    /// prefixes and catalog profile ids take precedence and never reach here.
    fn named_provider_profile_model_prefix(model: &str) -> Option<(String, String)> {
        let (prefix, rest) = model.split_once(':')?;
        if explicit_model_provider_prefix(model).is_some()
            || Self::openai_compatible_model_prefix(model).is_some()
        {
            return None;
        }
        let prefix = prefix.trim();
        let rest = rest.trim();
        if prefix.is_empty() || rest.is_empty() {
            return None;
        }
        crate::config::config()
            .providers
            .contains_key(prefix)
            .then(|| (prefix.to_string(), rest.to_string()))
    }

    /// Bind (or reuse) the runtime for a named config provider profile and
    /// select `model` on it (issue #444).
    fn set_model_on_named_provider_profile(&self, profile_name: &str, model: &str) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            anyhow::bail!("Model cannot be empty");
        }
        let config = crate::config::config()
            .providers
            .get(profile_name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Unknown provider profile '{}'", profile_name))?;

        let expected_api_method = format!("openai-compatible:{}", profile_name);
        let registry = ProviderRegistry::new(self);
        let provider = {
            let existing = registry
                .compatible_profile(profile_name)
                .filter(|provider| {
                    provider
                        .direct_openai_compatible_route_parts()
                        .map(|(_provider, api_method, _detail)| api_method == expected_api_method)
                        .unwrap_or(false)
                });
            if let Some(provider) = existing {
                provider
            } else {
                let provider = external::instantiate_openrouter_runtime(
                    external::OpenRouterRuntimeSpec::NamedProfile {
                        name: profile_name.to_string(),
                        config,
                    },
                )?;
                registry
                    .install_compatible_profile(profile_name.to_string(), Arc::clone(&provider));
                provider
            }
        };
        provider.set_model(model)?;
        registry.set_active_compatible_profile(profile_name.to_string());
        self.set_active_provider(ActiveProvider::OpenRouter);
        Ok(())
    }

    fn set_model_on_provider(&self, provider: ActiveProvider, model: &str) -> Result<()> {
        self.set_model_on_provider_with_credential_modes(provider, model, None, None)
    }

    fn set_model_on_provider_with_credential_modes(
        &self,
        provider: ActiveProvider,
        model: &str,
        openai_credential_mode: Option<openai::OpenAICredentialMode>,
        anthropic_credential_mode: Option<anthropic::AnthropicCredentialMode>,
    ) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            anyhow::bail!("Model cannot be empty");
        }

        self.reconcile_auth_if_provider_missing(provider);

        match provider {
            ActiveProvider::Claude => {
                let model = model_name_for_provider(provider, model);
                if let Some(anthropic) = self.anthropic_provider() {
                    if let Some(mode) = anthropic_credential_mode {
                        anthropic.set_credential_mode(mode)?;
                    }
                    anthropic.set_model(&model)?;
                } else if let Some(claude) = self.claude_provider() {
                    claude.set_model(&model)?;
                } else {
                    anyhow::bail!(
                        "Claude credentials not available. Run `alphacode login --provider claude` first."
                    );
                }
                self.set_active_provider(ActiveProvider::Claude);
                Ok(())
            }
            ActiveProvider::OpenAI => {
                let Some(openai) = self.openai_provider() else {
                    // No OpenAI runtime: still run the same model-name
                    // validation the runtime itself would. A cross-provider
                    // model under a forced/locked OpenAI selection must report
                    // the real problem (wrong model family), not demand a
                    // login that would never make the model valid. Keeps the
                    // error independent of which credentials exist on disk.
                    if !known_openai_model_ids().iter().any(|known| known == model) {
                        anyhow::bail!(
                            "Unsupported OpenAI model '{}'. Use /model to choose from the models available to your account.",
                            model
                        );
                    }
                    anyhow::bail!(
                        "OpenAI credentials not available. Run `alphacode login --provider openai` first."
                    );
                };
                if let Some(mode) = openai_credential_mode {
                    openai.set_credential_mode(mode)?;
                }
                openai.set_model(model)?;
                self.set_active_provider(ActiveProvider::OpenAI);
                Ok(())
            }
            ActiveProvider::Copilot => {
                let Some(copilot) = self.copilot_provider() else {
                    anyhow::bail!(
                        "GitHub Copilot credentials not available. Run `alphacode login --provider copilot` first."
                    );
                };
                copilot.set_model(model)?;
                self.set_active_provider(ActiveProvider::Copilot);
                Ok(())
            }
            ActiveProvider::Antigravity => {
                let Some(antigravity) = self.antigravity_provider() else {
                    anyhow::bail!(
                        "Antigravity credentials not available. Run `alphacode login --provider antigravity` first."
                    );
                };
                antigravity.set_model(model)?;
                self.set_active_provider(ActiveProvider::Antigravity);
                Ok(())
            }
            ActiveProvider::Gemini => {
                let Some(gemini) = self.gemini_provider() else {
                    anyhow::bail!(
                        "Gemini credentials not available. Run `alphacode login --provider gemini` first."
                    );
                };
                gemini.set_model(model)?;
                self.set_active_provider(ActiveProvider::Gemini);
                Ok(())
            }
            ActiveProvider::Cursor => {
                let Some(cursor) = self.cursor_provider() else {
                    anyhow::bail!(
                        "Cursor credentials not available. Run `alphacode login --provider cursor` first."
                    );
                };
                cursor.set_model(model)?;
                self.set_active_provider(ActiveProvider::Cursor);
                Ok(())
            }
            ActiveProvider::Bedrock => {
                let Some(bedrock) = self.bedrock_provider() else {
                    if !bedrock::BedrockProvider::is_compiled_in() {
                        anyhow::bail!("{}", bedrock::NO_AWS_SDK_SUPPORT);
                    }
                    anyhow::bail!(
                        "AWS Bedrock credentials not available. Configure AWS credentials and region first."
                    );
                };
                bedrock.set_model(model)?;
                self.set_active_provider(ActiveProvider::Bedrock);
                Ok(())
            }
            ActiveProvider::Muse => {
                let Some(muse) = self.muse_provider() else {
                    anyhow::bail!("Muse.ai is not connected. Run alphacode login --provider muse.");
                };
                muse.set_model(model)?;
                self.set_active_provider(ActiveProvider::Muse);
                Ok(())
            }
            ActiveProvider::OpenRouter => {
                // Decide whether the slot must be rebound to the real
                // OpenRouter API-key runtime. Rebinding repairs a slot left
                // flavored as a *known catalog profile* runtime by startup
                // profile env (e.g. a Cerebras login applied globally, then
                // the slot was built as Cerebras), so an OpenRouter-targeted
                // switch reaches the real aggregator again. But a *custom*
                // OpenAI-compatible endpoint (generic profile or named config
                // profile) owns the slot
                // legitimately: its model IDs are provider-local and must not
                // be re-routed through OpenRouter (or fail outright because no
                // OPENROUTER_API_KEY is configured).
                let needs_rebind = match self.openrouter_provider().as_deref() {
                    None => true,
                    Some(provider) => {
                        !provider.supports_provider_routing_features()
                            && provider
                                .direct_openai_compatible_route_parts()
                                .and_then(|(_provider, api_method, _detail)| {
                                    api_method
                                    .strip_prefix("openai-compatible:")
                                    .map(str::trim)
                                    .and_then(
                                        crate::provider_catalog::openai_compatible_profile_by_id,
                                    )
                                })
                                .map(|profile| {
                                    profile.id != crate::provider_catalog::OPENAI_COMPAT_PROFILE.id
                                })
                                .unwrap_or(false)
                    }
                };
                let (openrouter, install_openrouter) = if needs_rebind {
                    let openrouter = external::instantiate_openrouter_runtime(
                        external::OpenRouterRuntimeSpec::OpenRouterApiKey,
                    )?;
                    (openrouter, true)
                } else {
                    let Some(openrouter) = self.openrouter_provider() else {
                        anyhow::bail!(
                            "OpenRouter/OpenAI-compatible credentials not available. Set the configured API key or run `alphacode login --provider openrouter` first."
                        );
                    };
                    (openrouter, false)
                };
                openrouter.set_model(model)?;
                if install_openrouter {
                    *self
                        .openrouter
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(openrouter);
                }
                self.clear_active_openai_compatible_profile();
                self.set_active_provider(ActiveProvider::OpenRouter);
                Ok(())
            }
        }
    }

    fn set_model_on_openai_compatible_profile(
        &self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
        model: &str,
    ) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            anyhow::bail!("Model cannot be empty");
        }
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
            anyhow::bail!(
                "{} credentials not available. Run `alphacode login --provider {}` first.",
                resolved.display_name,
                resolved.id,
            );
        }

        self.bind_compatible_model(profile, model)
    }

    fn bind_compatible_model(
        &self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
        model: &str,
    ) -> Result<()> {
        let profile_id = profile.id.to_owned();
        let registry = ProviderRegistry::new(self);
        let provider = {
            let existing = registry.compatible_profile(&profile_id).filter(|provider| {
                provider
                    .direct_openai_compatible_route_parts()
                    .and_then(|(_provider, api_method, _detail)| {
                        api_method
                            .strip_prefix("openai-compatible:")
                            .map(|profile| profile.trim().to_string())
                    })
                    .as_deref()
                    == Some(profile_id.as_str())
            });
            if let Some(provider) = existing {
                provider
            } else {
                let provider = external::instantiate_openrouter_runtime(
                    external::OpenRouterRuntimeSpec::CompatibleProfile(profile),
                )?;
                registry.install_compatible_profile(profile_id.clone(), Arc::clone(&provider));
                provider
            }
        };
        provider.set_model(model)?;
        registry.set_active_compatible_profile(profile_id);
        self.set_active_provider(ActiveProvider::OpenRouter);
        Ok(())
    }

    fn fork_model_switch_request(&self, active: ActiveProvider, current_model: &str) -> String {
        let prefix = match active {
            ActiveProvider::Claude => {
                if let Some(anthropic) = self.anthropic_provider() {
                    // OAuth/ApiKey emit their canonical model prefix; Auto keeps
                    // the bare provider key (route without pinning a credential).
                    anthropic
                        .credential_mode()
                        .auth_route(crate::alphacode_provider_core::DualAuthProvider::Anthropic)
                        .map(|route| route.model_prefix())
                        .unwrap_or("claude")
                } else {
                    "claude"
                }
            }
            ActiveProvider::OpenAI => {
                if let Some(openai) = self.openai_provider() {
                    openai
                        .credential_mode()
                        .auth_route(crate::alphacode_provider_core::DualAuthProvider::OpenAI)
                        .map(|route| route.model_prefix())
                        .unwrap_or("openai")
                } else {
                    "openai"
                }
            }
            ActiveProvider::Copilot => "copilot",
            ActiveProvider::Antigravity => "antigravity",
            ActiveProvider::Gemini => "gemini",
            ActiveProvider::Cursor => "cursor",
            ActiveProvider::Bedrock => "bedrock",
            ActiveProvider::Muse => "muse",
            ActiveProvider::OpenRouter => {
                if let Some(openrouter) = self.active_openrouter_execution_provider()
                    && let Some((_provider, api_method, _detail)) =
                        openrouter.direct_openai_compatible_route_parts()
                    && let Some(profile_id) = api_method
                        .strip_prefix("openai-compatible:")
                        .map(str::trim)
                        .filter(|profile_id| !profile_id.is_empty())
                {
                    return format!("{profile_id}:{current_model}");
                }
                if let Some(openrouter) = self.openrouter_provider()
                    && let Some(provider_pin) = openrouter.explicit_provider_pin_for_current_model()
                {
                    return format!("openrouter:{current_model}@{provider_pin}");
                }
                "openrouter"
            }
        };
        format!("{prefix}:{current_model}")
    }
}

impl Default for MultiProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Get the prompt cache TTL in seconds for a given provider name.
/// Returns None if the provider doesn't support prompt caching or TTL is unknown.
pub fn cache_ttl_for_provider(provider: &str) -> Option<u64> {
    cache_ttl_for_provider_model(provider, None)
}

/// Get the prompt cache TTL in seconds for a given provider/model pair.
///
/// This is provider cache-retention policy: it depends only on provider
/// families (anthropic/openai/...) and their model capabilities, so it lives
/// in `provider` rather than the UI layer.
pub fn cache_ttl_for_provider_model(provider: &str, model: Option<&str>) -> Option<u64> {
    match provider.to_lowercase().as_str() {
        "anthropic" | "claude" => Some(if anthropic::is_cache_ttl_1h() {
            60 * 60
        } else {
            300
        }),
        "openai" => {
            if model
                .map(openai::supports_extended_prompt_cache_retention)
                .unwrap_or(false)
            {
                Some(24 * 60 * 60)
            } else {
                Some(300)
            }
        }
        "openrouter" => Some(300),
        "alphacode subscription" => Some(300),
        "gemini" => Some(300),
        "copilot" => None,
        "cursor" => None,
        "antigravity" => None,
        _ => None,
    }
}

#[cfg(test)]
mod tests;

#[path = "auth_refresh.rs"]
mod auth_refresh;

#[path = "provider_interface.rs"]
mod provider_interface;
