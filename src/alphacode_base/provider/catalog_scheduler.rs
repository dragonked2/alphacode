//! Background scheduler for OpenAI-compatible provider catalog refreshes.
//!
//! Historically, catalog refreshes were scheduled as a *side effect of
//! rendering routes*: every `model_routes()` build walked every configured
//! OpenAI-compatible profile and, for each stale or missing disk cache,
//! scheduled a background `/models` fetch. Because the route memo has a short
//! TTL, that meant attaching a new session (or opening the model picker) could
//! fan out dozens of HTTP requests.
//!
//! Rendering and refreshing are now separate concerns:
//!
//! - Route building is pure: it reads disk/memory caches and never performs or
//!   schedules I/O.
//! - This scheduler owns refresh cadence. One process-global task sweeps the
//!   configured profiles on a fixed interval and asks the runtime hook to
//!   refresh only the caches that are actually stale or missing.
//!
//! The runtime-side scheduler (`alphacode-provider-openrouter-runtime`) still
//! applies its own per-profile single-flight guard and exponential failure
//! backoff, so a sweep is cheap and idempotent.

use std::sync::OnceLock;
use std::time::Duration;

/// How often the general sweeper wakes up. Local profiles have their own
/// faster polling task; hosted catalogs refresh at their 60-minute TTL.
///
/// This remains a low-frequency backstop for hosted profiles.
const SWEEP_INTERVAL: Duration = Duration::from_secs(600);
const LOCAL_PROFILE_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Delay before the first sweep. Startup already has plenty of contention
/// (auth, session restore, first render), and cached catalogs are served
/// immediately, so there is no reason to add a request burst to it.
///
/// Increased from 30s to 60s to give free-tier providers (GMI Cloud, OpenRouter
/// free) more time to stabilize after startup before background /models calls
/// begin.
const INITIAL_SWEEP_DELAY: Duration = Duration::from_secs(60);

static SCHEDULER_STARTED: OnceLock<()> = OnceLock::new();

/// Invalidate every memoized route catalog in the process. Called when
/// catalogs change out-of-band (refresh completion, auth changes), which is
/// what keeps the route memo TTL a backstop rather than the mechanism.
pub fn bump_catalog_generation() {
    super::CATALOG_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Start the background catalog sweeper once per process.
///
/// Safe and cheap to call from hot paths (route building calls it): after the
/// first successful start this is a single atomic load. It is a no-op when no
/// tokio runtime is available, and will start on a later call once one is.
pub(crate) fn ensure_started() {
    if SCHEDULER_STARTED.get().is_some() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        // No runtime yet (early startup, sync tests, CLI one-shots). Leave the
        // OnceLock unset so a later call from an async context can start it.
        return;
    };
    if SCHEDULER_STARTED.set(()).is_err() {
        return;
    }

    let local_handle = handle.clone();
    local_handle.spawn(async move {
        tokio::time::sleep(LOCAL_PROFILE_POLL_INTERVAL).await;
        loop {
            if !catalog_sweeper_disabled() {
                refresh_configured_local_profile_catalogs("local model catalog poll");
            }
            tokio::time::sleep(LOCAL_PROFILE_POLL_INTERVAL).await;
        }
    });

    handle.spawn(async move {
        tokio::time::sleep(INITIAL_SWEEP_DELAY).await;
        loop {
            sweep_stale_profile_catalogs();
            tokio::time::sleep(SWEEP_INTERVAL).await;
        }
    });
}

/// Whether a profile's on-disk catalog cache is missing, mismatched, or stale
/// and therefore worth a background refresh.
///
/// This is the pure predicate the sweeper acts on. Route building deliberately
/// does not call it: rendering must never schedule I/O.
pub(crate) fn profile_catalog_cache_needs_refresh(
    profile: crate::provider_catalog::OpenAiCompatibleProfile,
) -> bool {
    let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
    match super::cached_live_models_for_openai_compatible_profile(&resolved) {
        Some((_, cache_is_stale)) => cache_is_stale,
        // Missing or endpoint-mismatched cache: nothing usable to serve.
        None => true,
    }
}

/// Check if the background catalog sweeper is disabled via environment variable.
///
/// `ALPHACODE_DISABLE_CATALOG_REFRESH=1` completely disables all background
/// catalog refresh sweeps. This is useful for users on free-tier providers
/// (GMI Cloud, OpenRouter free) who want to minimize background API calls
/// to avoid rate limits. Models will only be fetched on-demand (first use)
/// from disk cache.
fn catalog_sweeper_disabled() -> bool {
    std::env::var("ALPHACODE_DISABLE_CATALOG_REFRESH")
        .ok()
        .is_some_and(|v| {
            let v = v.trim().to_ascii_lowercase();
            matches!(v.as_str(), "1" | "true" | "yes" | "on")
        })
}

/// Schedule refreshes for every configured profile whose catalog cache is
/// stale or missing. Returns the number of refreshes actually scheduled, which
/// is typically zero on most sweeps.
fn sweep_stale_profile_catalogs() -> usize {
    if catalog_sweeper_disabled() {
        return 0;
    }

    refresh_configured_profile_catalogs("scheduled catalog sweep")
}

/// Keep built-in local catalogs current without sweeping hosted profiles every
/// few seconds. The auth-change path also calls the general scheduler, so a
/// newly logged-in local endpoint gets an immediate first fetch.
fn refresh_configured_local_profile_catalogs(context: &'static str) -> usize {
    let mut scheduled = 0;
    for profile in crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .copied()
    {
        if profile.id == crate::alphacode_provider_metadata::GRAPHROUTER_PROFILE_ID {
            continue;
        }
        if !profile_uses_local_endpoint(profile) {
            continue;
        }
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile)
            || !profile_catalog_cache_needs_refresh(profile)
        {
            continue;
        }
        if super::openrouter::maybe_schedule_openai_compatible_profile_catalog_refresh(
            profile, context,
        ) {
            scheduled += 1;
        }
    }
    scheduled
}

fn profile_uses_local_endpoint(profile: crate::provider_catalog::OpenAiCompatibleProfile) -> bool {
    let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
    crate::provider_catalog::openai_compat_base_is_local(&resolved.api_base)
}

/// Explicit auth changes also refresh cold profiles without waiting for a sweep.
/// The runtime hook keeps requests single-flight and applies failure backoff.
pub(super) fn refresh_configured_profile_catalogs(context: &'static str) -> usize {
    let mut scheduled = 0usize;

    for profile in crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .copied()
    {
        // The automatic free alias has no live catalog; its gateway's broader
        // /models response must never leak unrelated paid models into /model.
        if profile.id == crate::alphacode_provider_metadata::GRAPHROUTER_PROFILE_ID {
            continue;
        }
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            continue;
        }
        // A local `/login` is also an explicit request to refresh its current
        // live model list, even when a recent cache exists for the same URL.
        // Hosted profiles keep their freshness/rate-limit behavior.
        let force_local_refresh = context == "auth changed" && profile_uses_local_endpoint(profile);
        if !force_local_refresh && !profile_catalog_cache_needs_refresh(profile) {
            continue;
        }
        if super::openrouter::maybe_schedule_openai_compatible_profile_catalog_refresh(
            profile, context,
        ) {
            scheduled += 1;
        }
    }

    // The standard OpenRouter catalog lives in its own cache namespace and is
    // not refreshed by the active-provider path when a direct OpenAI-compatible
    // profile occupies the shared runtime slot. The scheduler hook is a no-op
    // when that cache is already fresh.
    if super::openrouter::maybe_schedule_standard_openrouter_catalog_refresh(context) {
        scheduled += 1;
    }

    if scheduled > 0 {
        crate::logging::info(&format!(
            "Catalog sweep scheduled {} background provider catalog refresh(es)",
            scheduled
        ));
    }

    scheduled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_started_is_a_noop_without_a_runtime() {
        // Must not panic when called from a synchronous context. The
        // process-global OnceLock may already be set by another test running
        // in parallel, so this asserts behavior (no panic, no spawn) rather
        // than global state.
        ensure_started();
    }

    #[tokio::test]
    async fn ensure_started_is_idempotent_under_a_runtime() {
        ensure_started();
        // A second call must not spawn another sweeper.
        ensure_started();
        assert!(SCHEDULER_STARTED.get().is_some());
    }

    #[test]
    fn sweep_interval_is_shorter_than_the_cache_staleness_window() {
        // The sweeper must wake often enough to notice a stale cache promptly,
        // but the staleness window is what actually paces refreshes.
        assert!(
            SWEEP_INTERVAL
                < Duration::from_secs(
                    super::super::OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS
                )
        );
    }
}
