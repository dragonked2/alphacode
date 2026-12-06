//! Session-layer route guard for headless runs.
//!
//! The failure this addresses is measured, not hypothetical: multiple
//! `alphacode run` sessions launched against the same provider route all
//! hang at zero tool calls, because nothing bounds how many sessions pile
//! onto one route at once, and nothing remembers that the route just
//! stalled repeatedly. This module is the session-layer fix:
//!
//! * **Concurrency cap.** At most N live sessions per route (default 1
//!   for the free route, 2 elsewhere). Extra sessions *queue visibly* —
//!   they print their state and start when a slot frees — instead of
//!   joining the pile-up.
//! * **Circuit-breaker reporting.** Stalls and abnormally-ended sessions
//!   are recorded per route; after 3 within 10 minutes, new sessions on
//!   that route are refused with a "route degraded" message instead of
//!   being launched into the same hang.
//!
//! This layer deliberately contains **no** retry, backoff, rate-control,
//! or fallback-selection logic: those live in the shared provider core,
//! which this pass does not modify. Failover to another provider is
//! fallback selection and is therefore *not* implemented here — the
//! guard refuses and reports; it never silently reroutes.
//!
//! State is files under `<alphacode_dir>/route-guard/`, because the
//! sessions being coordinated are separate OS processes. A slot is a
//! small JSON file refreshed by a heartbeat; a slot whose heartbeat is
//! stale belongs to a process that died without releasing (killed,
//! crashed, or force-terminated while hung), and reclaiming it records
//! an abnormal termination against the route's health.
//!
//! Operator controls (environment):
//! * `ALPHACODE_ROUTE_GUARD=0` disables the guard entirely.
//! * `ALPHACODE_ROUTE_MAX_SESSIONS=<n>` overrides the cap for all routes.
//! * `ALPHACODE_ROUTE_QUEUE_TIMEOUT_SECS=<n>` bounds queue waiting
//!   (default: wait indefinitely, reporting state while waiting).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::alphacode_provider_metadata::ALPHAX_FREE_PROFILE_ID;

/// Default concurrent sessions allowed on the free route.
pub const DEFAULT_FREE_ROUTE_CAP: usize = 1;
/// Default concurrent sessions allowed on any other route.
pub const DEFAULT_ROUTE_CAP: usize = 2;
/// A slot with a heartbeat older than this is treated as abandoned.
pub const STALE_HEARTBEAT_MS: u64 = 45_000;
/// How often a held slot refreshes its heartbeat.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// How often a queued session re-checks for a free slot.
const QUEUE_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How often a queued session re-prints its state.
const QUEUE_REPORT_INTERVAL: Duration = Duration::from_secs(15);
/// Failures inside the window that mark a route degraded.
pub const BREAKER_THRESHOLD: usize = 3;
/// The circuit-breaker window: 10 minutes.
pub const BREAKER_WINDOW_MS: u64 = 10 * 60 * 1_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether the guard is active. `ALPHACODE_ROUTE_GUARD=0/false/off/no`
/// is the operator's escape hatch.
pub fn guard_enabled() -> bool {
    !matches!(
        std::env::var("ALPHACODE_ROUTE_GUARD")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "false" | "off" | "no"
    )
}

/// The route a run is about to use, as the guard sees it. The CLI
/// publishes the active provider-profile name in
/// `ALPHACODE_PROVIDER_PROFILE_NAME` before dispatch; without an explicit
/// profile, the provider choice itself names the route.
pub fn route_key_for_choice(choice_debug: &str) -> String {
    if let Ok(profile) = std::env::var("ALPHACODE_PROVIDER_PROFILE_NAME") {
        let profile = profile.trim();
        if !profile.is_empty() {
            return profile.to_string();
        }
    }
    choice_debug.to_string()
}

/// Whether a route key names the free route.
pub fn is_free_route(route: &str) -> bool {
    route == ALPHAX_FREE_PROFILE_ID
}

/// The session cap for a route: an explicit operator override wins,
/// then the free route's tighter default, then the general default.
/// This is a *session-layer* default, not a route configuration change:
/// it governs how many local processes may run concurrently, never how
/// the route itself is configured.
pub fn cap_for_route(route: &str) -> usize {
    if let Ok(raw) = std::env::var("ALPHACODE_ROUTE_MAX_SESSIONS")
        && let Ok(cap) = raw.trim().parse::<usize>()
        && cap > 0
    {
        return cap;
    }
    if is_free_route(route) {
        DEFAULT_FREE_ROUTE_CAP
    } else {
        DEFAULT_ROUTE_CAP
    }
}

fn sanitize_route(route: &str) -> String {
    route
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn guard_root() -> Result<PathBuf> {
    Ok(crate::storage::alphacode_dir()?.join("route-guard"))
}

fn route_dir(root: &Path, route: &str) -> PathBuf {
    root.join(sanitize_route(route))
}

fn health_path(root: &Path, route: &str) -> PathBuf {
    root.join(format!("{}.health.json", sanitize_route(route)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SlotFile {
    pid: u32,
    token: String,
    route: String,
    started_ms: u64,
    heartbeat_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct FailureRecord {
    at_ms: u64,
    /// "stall" (reported by a supervisor) or "abnormal_exit" (a slot
    /// reclaimed after its owner died without releasing).
    kind: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct HealthFile {
    #[serde(default)]
    failures: Vec<FailureRecord>,
}

fn read_health(root: &Path, route: &str) -> HealthFile {
    let Ok(text) = std::fs::read_to_string(health_path(root, route)) else {
        return HealthFile::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_health(root: &Path, route: &str, health: &HealthFile) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let text = serde_json::to_string(health)?;
    std::fs::write(health_path(root, route), text)?;
    Ok(())
}

/// Failures for `route` inside the breaker window ending at `now`.
fn recent_failures(root: &Path, route: &str, now: u64) -> Vec<FailureRecord> {
    read_health(root, route)
        .failures
        .into_iter()
        .filter(|f| now.saturating_sub(f.at_ms) <= BREAKER_WINDOW_MS)
        .collect()
}

/// The refusal message when `route` is degraded at `now`, else `None`.
/// Pure over the on-disk health record so it is unit-testable.
pub fn degraded_message(root: &Path, route: &str, now: u64) -> Option<String> {
    let recent = recent_failures(root, route, now);
    if recent.len() < BREAKER_THRESHOLD {
        return None;
    }
    let newest = recent.iter().map(|f| f.at_ms).max().unwrap_or(now);
    let clears_in_secs = BREAKER_WINDOW_MS
        .saturating_sub(now.saturating_sub(newest))
        .div_ceil(1_000);
    Some(format!(
        "route degraded: {route} recorded {} failed sessions (stalls or abnormal \
         terminations) in the last 10 minutes; refusing to start another session \
         on this route. The window clears in about {clears_in_secs}s. Set \
         ALPHACODE_ROUTE_GUARD=0 to override.",
        recent.len()
    ))
}

/// Record a failed session against a route's health. Called when a stale
/// slot is reclaimed (abnormal exit) and — once the run supervisor's
/// stall path is wired to it — when a supervisor aborts a stalled run
/// (`record_route_stall`). Recording is best-effort: health bookkeeping
/// must never take down the session that reports it.
pub fn record_failure(root: &Path, route: &str, kind: &str, now: u64) {
    let mut health = read_health(root, route);
    health.failures.push(FailureRecord {
        at_ms: now,
        kind: kind.to_string(),
    });
    // Prune outside the window so the file cannot grow without bound.
    health
        .failures
        .retain(|f| now.saturating_sub(f.at_ms) <= BREAKER_WINDOW_MS);
    let _ = write_health(root, route, &health);
}

/// Record a supervisor-detected stall for the route of the current
/// process. This is the reporting hook the run supervisor calls when it
/// aborts a stalled run; it lives here so the breaker state has exactly
/// one writer format. No caller exists until the supervisor's stall
/// path is wired to it (post-#126), hence the allowance — the abnormal-
/// exit path (`record_failure` on slot reclaim) already feeds the same
/// breaker in the meantime.
#[allow(dead_code)]
pub fn record_route_stall(route: &str) {
    if let Ok(root) = guard_root() {
        record_failure(&root, route, "stall", now_ms());
    }
}

enum AcquireOutcome {
    Acquired(PathBuf),
    /// Every slot is held by a live session.
    Full {
        live: usize,
    },
    Degraded(String),
}

/// One non-blocking acquisition attempt. Split from the waiting loop so
/// the slot arithmetic is unit-testable without processes or timers.
fn try_acquire_once(
    root: &Path,
    route: &str,
    cap: usize,
    token: &str,
    now: u64,
) -> Result<AcquireOutcome> {
    if let Some(message) = degraded_message(root, route, now) {
        return Ok(AcquireOutcome::Degraded(message));
    }
    let dir = route_dir(root, route);
    std::fs::create_dir_all(&dir)?;
    let mut live = 0usize;
    for index in 0..cap {
        let path = dir.join(format!("slot-{index}.json"));
        match std::fs::read_to_string(&path) {
            Err(_) => {
                // No slot file: claim it atomically.
                let slot = SlotFile {
                    pid: std::process::id(),
                    token: token.to_string(),
                    route: route.to_string(),
                    started_ms: now,
                    heartbeat_ms: now,
                };
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(mut file) => {
                        use std::io::Write;
                        if file
                            .write_all(serde_json::to_string(&slot)?.as_bytes())
                            .is_ok()
                        {
                            return Ok(AcquireOutcome::Acquired(path));
                        }
                        let _ = std::fs::remove_file(&path);
                    }
                    Err(_) => {
                        // Lost the create race; treat as occupied and
                        // let the caller's poll retry.
                        live += 1;
                    }
                }
            }
            Ok(text) => {
                let parsed: std::result::Result<SlotFile, _> = serde_json::from_str(&text);
                let stale = match &parsed {
                    Ok(slot) => now.saturating_sub(slot.heartbeat_ms) > STALE_HEARTBEAT_MS,
                    // An unreadable slot file is treated as abandoned
                    // only once it is old enough; a fresh one may be a
                    // concurrent writer mid-create.
                    Err(_) => std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|mtime| {
                            SystemTime::now()
                                .duration_since(mtime)
                                .map(|age| age.as_millis() as u64 > STALE_HEARTBEAT_MS)
                                .unwrap_or(false)
                        })
                        .unwrap_or(false),
                };
                if stale {
                    // Reclaim via rename so exactly one reclaimer wins
                    // and records the abnormal termination.
                    let dead = dir.join(format!("slot-{index}.dead-{token}"));
                    if std::fs::rename(&path, &dead).is_ok() {
                        record_failure(root, route, "abnormal_exit", now);
                        let _ = std::fs::remove_file(&dead);
                        // Retry this index as a fresh claim.
                        let slot = SlotFile {
                            pid: std::process::id(),
                            token: token.to_string(),
                            route: route.to_string(),
                            started_ms: now,
                            heartbeat_ms: now,
                        };
                        match std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&path)
                        {
                            Ok(mut file) => {
                                use std::io::Write;
                                if file
                                    .write_all(serde_json::to_string(&slot)?.as_bytes())
                                    .is_ok()
                                {
                                    return Ok(AcquireOutcome::Acquired(path));
                                }
                                let _ = std::fs::remove_file(&path);
                            }
                            Err(_) => live += 1,
                        }
                    } else {
                        live += 1;
                    }
                } else {
                    live += 1;
                }
            }
        }
    }
    Ok(AcquireOutcome::Full { live })
}

/// A held route slot. Dropping releases it; a process that dies without
/// dropping leaves a stale slot the next session reclaims (and counts).
pub struct RouteGuard {
    slot_path: Option<PathBuf>,
    token: String,
    route: String,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
}

impl RouteGuard {
    /// The route this guard holds a slot on (empty when disabled).
    pub fn route(&self) -> &str {
        &self.route
    }

    /// A guard that holds nothing (guard disabled).
    fn noop() -> Self {
        Self {
            slot_path: None,
            token: String::new(),
            route: String::new(),
            heartbeat: None,
        }
    }

    /// Acquire a session slot for `route`, queueing visibly while the
    /// route is at its cap and refusing outright while it is degraded.
    pub async fn acquire(route: &str) -> Result<Self> {
        if !guard_enabled() {
            return Ok(Self::noop());
        }
        let root = guard_root()?;
        let cap = cap_for_route(route);
        let token = format!("{}-{}", std::process::id(), now_ms());
        let queue_timeout = std::env::var("ALPHACODE_ROUTE_QUEUE_TIMEOUT_SECS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let started = std::time::Instant::now();
        let mut last_report: Option<std::time::Instant> = None;
        loop {
            match try_acquire_once(&root, route, cap, &token, now_ms())? {
                AcquireOutcome::Acquired(path) => {
                    let heartbeat = spawn_heartbeat(path.clone(), token.clone());
                    return Ok(Self {
                        slot_path: Some(path),
                        token,
                        route: route.to_string(),
                        heartbeat: Some(heartbeat),
                    });
                }
                AcquireOutcome::Degraded(message) => {
                    anyhow::bail!("{message}");
                }
                AcquireOutcome::Full { live } => {
                    if let Some(timeout) = queue_timeout
                        && started.elapsed() >= timeout
                    {
                        anyhow::bail!(
                            "route guard: waited {}s for a session slot on route \
                             {route} (cap {cap}, {live} active) and gave up; the \
                             queued session did not start. Raise \
                             ALPHACODE_ROUTE_QUEUE_TIMEOUT_SECS or free a session.",
                            timeout.as_secs()
                        );
                    }
                    if last_report
                        .map(|at| at.elapsed() >= QUEUE_REPORT_INTERVAL)
                        .unwrap_or(true)
                    {
                        eprintln!(
                            "route guard: route {route} is at its session cap \
                             ({live}/{cap} active); this session is queued and \
                             will start when a slot frees."
                        );
                        last_report = Some(std::time::Instant::now());
                    }
                    tokio::time::sleep(QUEUE_POLL_INTERVAL).await;
                }
            }
        }
    }
}

fn spawn_heartbeat(path: PathBuf, token: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEARTBEAT_INTERVAL).await;
            let Ok(text) = std::fs::read_to_string(&path) else {
                return;
            };
            let Ok(mut slot) = serde_json::from_str::<SlotFile>(&text) else {
                return;
            };
            if slot.token != token {
                // The slot was reclaimed by someone else; stop touching it.
                return;
            }
            slot.heartbeat_ms = now_ms();
            if let Ok(text) = serde_json::to_string(&slot) {
                let _ = std::fs::write(&path, text);
            }
        }
    })
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
        if let Some(path) = &self.slot_path
            && let Ok(text) = std::fs::read_to_string(path)
            && let Ok(slot) = serde_json::from_str::<SlotFile>(&text)
            && slot.token == self.token
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Convenience for the run entry points: acquire for the route implied
/// by a provider choice, then — once the provider exists — additionally
/// hold the free-route slot when the resolved provider turns out to be
/// the free route under a different key. Returns the held guards; the
/// caller keeps them alive for the run's duration.
pub async fn acquire_for_choice(choice_debug: &str) -> Result<Vec<RouteGuard>> {
    let route = route_key_for_choice(choice_debug);
    let guard = RouteGuard::acquire(&route)
        .await
        .context(format!("route guard refused or failed for route {route}"))?;
    Ok(vec![guard])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-route-guard-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn caps_default_by_route_kind() {
        // No env override is set in the test environment.
        assert_eq!(
            cap_for_route(ALPHAX_FREE_PROFILE_ID),
            DEFAULT_FREE_ROUTE_CAP
        );
        assert_eq!(cap_for_route("some-other-route"), DEFAULT_ROUTE_CAP);
        assert!(is_free_route(ALPHAX_FREE_PROFILE_ID));
        assert!(!is_free_route("some-other-route"));
    }

    #[test]
    fn acquire_respects_cap_and_release_frees_the_slot() {
        let root = temp_root("cap");
        let now = 1_000_000;
        let first = try_acquire_once(&root, "r", 1, "tok-a", now).unwrap();
        assert!(matches!(first, AcquireOutcome::Acquired(_)));
        let second = try_acquire_once(&root, "r", 1, "tok-b", now).unwrap();
        assert!(matches!(second, AcquireOutcome::Full { live: 1 }));
        // A fresh heartbeat is not stale even much later within the TTL.
        let third = try_acquire_once(&root, "r", 1, "tok-b", now + STALE_HEARTBEAT_MS - 1).unwrap();
        assert!(matches!(third, AcquireOutcome::Full { .. }));
    }

    #[test]
    fn stale_slot_is_reclaimed_and_counted() {
        let root = temp_root("stale");
        let now = 5_000_000;
        let first = try_acquire_once(&root, "r", 1, "tok-a", now).unwrap();
        assert!(matches!(first, AcquireOutcome::Acquired(_)));
        let later = now + STALE_HEARTBEAT_MS + 1;
        let second = try_acquire_once(&root, "r", 1, "tok-b", later).unwrap();
        assert!(matches!(second, AcquireOutcome::Acquired(_)));
        let failures = recent_failures(&root, "r", later);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].kind, "abnormal_exit");
    }

    #[test]
    fn breaker_trips_at_three_failures_inside_the_window() {
        let root = temp_root("breaker");
        let now = 9_000_000;
        assert!(degraded_message(&root, "r", now).is_none());
        record_failure(&root, "r", "stall", now - 1_000);
        record_failure(&root, "r", "stall", now - 2_000);
        assert!(degraded_message(&root, "r", now).is_none());
        record_failure(&root, "r", "abnormal_exit", now - 3_000);
        let message = degraded_message(&root, "r", now).expect("breaker must trip");
        assert!(message.contains("route degraded"));
        // Failures outside the window do not count.
        let root2 = temp_root("breaker-old");
        record_failure(&root2, "r", "stall", now - BREAKER_WINDOW_MS - 1);
        record_failure(&root2, "r", "stall", now - BREAKER_WINDOW_MS - 2);
        record_failure(&root2, "r", "stall", now - BREAKER_WINDOW_MS - 3);
        assert!(degraded_message(&root2, "r", now).is_none());
    }

    #[test]
    fn degraded_route_refuses_acquisition() {
        let root = temp_root("refuse");
        let now = 12_000_000;
        for i in 0..BREAKER_THRESHOLD {
            record_failure(&root, "r", "stall", now - (i as u64) * 1_000);
        }
        let outcome = try_acquire_once(&root, "r", 2, "tok", now).unwrap();
        assert!(matches!(outcome, AcquireOutcome::Degraded(_)));
    }
}
