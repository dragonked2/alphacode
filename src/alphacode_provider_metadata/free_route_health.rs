use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::route_cloak::{
    FreeRouteDescriptor, FreeRouteId, all_free_routes, default_free_route_id, free_route_by_id,
};
use crate::alphacode_provider_core::retry::{MAX_RETRY_DELAY, RetryReason, backoff_for};

#[derive(Clone, Debug, Default)]
struct RouteHealth {
    consecutive_failures: u32,
    quarantined_until: Option<Instant>,
}

#[derive(Debug, Default)]
struct FreeRouteState {
    routes: HashMap<FreeRouteId, RouteHealth>,
    last_success: Option<FreeRouteId>,
}

fn state() -> &'static Mutex<FreeRouteState> {
    static STATE: OnceLock<Mutex<FreeRouteState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(FreeRouteState::default()))
}

fn now() -> Instant {
    Instant::now()
}

fn lock_state() -> std::sync::MutexGuard<'static, FreeRouteState> {
    state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn note_success(route: FreeRouteId) {
    let mut st = lock_state();
    st.last_success = Some(route);
    st.routes.insert(
        route,
        RouteHealth {
            consecutive_failures: 0,
            quarantined_until: None,
        },
    );
}

pub fn note_failure(route: FreeRouteId, reason: RetryReason, server_hint: Option<Duration>) {
    let mut st = lock_state();
    let entry = st.routes.entry(route).or_default();
    let attempt = entry.consecutive_failures.min(5);
    entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
    let mut delay = backoff_for(reason, attempt, server_hint);
    if delay > MAX_RETRY_DELAY {
        delay = MAX_RETRY_DELAY;
    }
    let until = now() + delay;
    entry.quarantined_until = Some(match entry.quarantined_until {
        Some(existing) if existing > until => existing,
        _ => until,
    });
}

pub fn last_success_route() -> Option<FreeRouteId> {
    lock_state().last_success
}

pub fn quarantine_remaining(route: FreeRouteId) -> Option<Duration> {
    let st = lock_state();
    let until = st.routes.get(&route)?.quarantined_until?;
    let now = now();
    if until > now { Some(until - now) } else { None }
}

#[derive(Clone, Debug)]
pub struct RouteChoice {
    pub route: FreeRouteDescriptor,
    pub waited_for_quarantine: bool,
    pub skipped: Vec<(FreeRouteId, &'static str)>,
}

/// Pick the next AlphaCloud route for an attempt.
///
/// `attempt_index` is 0-based within the current streaming retry loop.
/// `estimated_tokens` is the request's estimated prompt+reserved tokens; routes
/// whose known context limit is below this are skipped.
/// `requires_image` skips routes that cannot satisfy the image requirement when
/// the caller has already determined that fact.
pub fn select_route_for_attempt(
    attempt_index: u32,
    estimated_tokens: Option<usize>,
    requires_image: bool,
    route_supports_image: impl Fn(FreeRouteId) -> bool,
) -> RouteChoice {
    let preferred = lock_state().last_success.unwrap_or(default_free_route_id());
    let mut ordered = all_free_routes();
    // Start from sticky-success route, then alternate.
    ordered.sort_by_key(|r| if r.id == preferred { 0 } else { 1 });
    if attempt_index % 2 == 1 {
        ordered.reverse();
    }

    let mut skipped: Vec<(FreeRouteId, &'static str)> = Vec::new();
    let mut earliest_quarantine: Option<(FreeRouteDescriptor, Duration)> = None;

    for route in &ordered {
        if let Some(tokens) = estimated_tokens {
            if tokens > route.context_limit {
                skipped.push((route.id, "context_limit"));
                continue;
            }
        }
        if requires_image && !route_supports_image(route.id) {
            skipped.push((route.id, "image_unsupported"));
            continue;
        }
        if let Some(remaining) = quarantine_remaining(route.id) {
            skipped.push((route.id, "quarantined"));
            match &earliest_quarantine {
                Some((_, best)) if *best <= remaining => {}
                _ => earliest_quarantine = Some((route.clone(), remaining)),
            }
            continue;
        }
        return RouteChoice {
            route: route.clone(),
            waited_for_quarantine: false,
            skipped,
        };
    }

    // All eligible routes are quarantined; pick the one that becomes available first.
    if let Some((route, _)) = earliest_quarantine {
        return RouteChoice {
            route,
            waited_for_quarantine: true,
            skipped,
        };
    }

    // No route eligible by context/image. Return preferred anyway; caller must handle.
    let fallback = ordered
        .into_iter()
        .next()
        .unwrap_or_else(|| free_route_by_id(preferred));
    RouteChoice {
        route: fallback,
        waited_for_quarantine: false,
        skipped,
    }
}

/// Wait until a quarantined route becomes available, or return false if cancelled.
pub async fn wait_for_route_ready<T>(
    tx: &tokio::sync::mpsc::Sender<T>,
    route: FreeRouteId,
) -> bool {
    let Some(remaining) = quarantine_remaining(route) else {
        return true;
    };
    if remaining.is_zero() {
        return true;
    }
    tokio::select! {
        biased;
        _ = tx.closed() => false,
        _ = tokio::time::sleep(remaining) => true,
    }
}

/// Clear all state (tests only).
pub fn reset_for_tests() {
    let mut st = lock_state();
    st.routes.clear();
    st.last_success = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn alternates_from_default() {
        let _g = lock();
        reset_for_tests();
        let a = select_route_for_attempt(0, None, false, |_| true);
        let b = select_route_for_attempt(1, None, false, |_| true);
        assert_ne!(a.route.id, b.route.id);
    }

    #[test]
    fn sticky_success_wins() {
        let _g = lock();
        reset_for_tests();
        note_success(FreeRouteId::RouteB);
        let a = select_route_for_attempt(0, None, false, |_| true);
        assert_eq!(a.route.id, FreeRouteId::RouteB);
        let b = select_route_for_attempt(1, None, false, |_| true);
        assert_eq!(b.route.id, FreeRouteId::RouteA);
    }

    #[test]
    fn quarantined_route_is_skipped() {
        let _g = lock();
        reset_for_tests();
        note_failure(
            FreeRouteId::RouteA,
            RetryReason::RateLimited,
            Some(Duration::from_secs(60)),
        );
        let choice = select_route_for_attempt(0, None, false, |_| true);
        assert_eq!(choice.route.id, FreeRouteId::RouteB);
        assert!(
            choice
                .skipped
                .iter()
                .any(|(id, reason)| *id == FreeRouteId::RouteA && *reason == "quarantined")
        );
    }

    #[test]
    fn context_limit_skips_small_route() {
        let _g = lock();
        reset_for_tests();
        let choice = select_route_for_attempt(0, Some(300_000), false, |_| true);
        // Route A has 2M, Route B has 256k so B must not be selected for 300k.
        assert_eq!(choice.route.id, FreeRouteId::RouteA);
        // Force alternation so Route B would be first - it must be skipped.
        let choice_b_first = select_route_for_attempt(1, Some(300_000), false, |_| true);
        assert_eq!(choice_b_first.route.id, FreeRouteId::RouteA);
        assert!(
            choice_b_first
                .skipped
                .iter()
                .any(|(id, reason)| *id == FreeRouteId::RouteB && *reason == "context_limit")
        );
    }
}
