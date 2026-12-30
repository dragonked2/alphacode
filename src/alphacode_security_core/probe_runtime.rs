//! Target-independent execution guards for hypothesis-driven probes.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

/// Persist this alongside the hypothesis queue, including parked entries.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeBudget {
    pub hypothesis_id: String,
    pub oracle: String,
    pub counter_hypothesis: String,
    pub reopen_condition: String,
    pub attempts_max: u32,
    pub attempts: u32,
    pub parked: bool,
    /// The TTL watchdog for the session behind this budget: it learns
    /// the copy's expiry from replies (`expires_at` / `ttl_sec`) and
    /// invalidates measurements taken after it. Defaulted for budgets
    /// persisted before the watchdog existed.
    #[serde(default)]
    pub ttl: super::ttl_watchdog::TtlWatchdog,
}

impl ProbeBudget {
    /// Charge before dispatch so failed requests still consume budget.
    pub fn begin_attempt(&mut self) -> Result<(), &'static str> {
        if self.hypothesis_id.trim().is_empty()
            || self.oracle.trim().is_empty()
            || self.counter_hypothesis.trim().is_empty()
            || self.reopen_condition.trim().is_empty()
        {
            return Err("hypothesis id, oracle, counter-hypothesis and reopen condition required");
        }
        if self.parked || self.attempts >= self.attempts_max {
            self.parked = true;
            return Err("hypothesis parked: attempt budget exhausted");
        }
        self.attempts += 1;
        if self.attempts == self.attempts_max {
            self.parked = true;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: serde_json::Value,
    pub session_valid: bool,
    /// Set when the copy's remaining lifetime dropped under the
    /// watchdog's warning threshold on this reply: renew before it
    /// expires, or the next measurement is INVALID.
    #[serde(default)]
    pub ttl_warning: Option<String>,
}

/// Implementations own login/MFA and credential persistence. Refresh is bounded
/// to one attempt; a failed session canary invalidates the measurement.
pub trait ProbeTransport {
    fn canary(&mut self) -> bool;
    fn refresh(&mut self) -> Result<(), String>;
    fn request(&mut self, hypothesis_id: &str) -> Result<ProbeResponse, String>;
}

pub fn execute_probe(
    transport: &mut impl ProbeTransport,
    budget: &mut ProbeBudget,
    replay_safe: bool,
) -> Result<ProbeResponse, String> {
    if !transport.canary() {
        return Err("invalid: pre-probe canary failed".into());
    }
    // The TTL watchdog: a copy that has expired must never be probed
    // as if it were live. The measured failure was a copy expiring
    // silently mid-run, after which a 410 body masqueraded as a
    // finding. Expiry is checked here, before any attempt is charged.
    let now = chrono::Utc::now().timestamp();
    if budget.ttl.is_expired(now) {
        return Err(
            "invalid: session expired (copy lifetime ended); renew the session \
             before probing again — results from an expired copy are INVALID"
                .into(),
        );
    }
    budget.begin_attempt().map_err(str::to_owned)?;
    let mut response = transport.request(&budget.hypothesis_id)?;
    // Learn the copy's expiry from every reply, and warn once inside
    // the final fifteen minutes so the session can be renewed before
    // it dies mid-hunt.
    budget.ttl.observe_reply(&response.body, now);
    if budget.ttl.warn_due(now) {
        let remaining = budget.ttl.remaining_secs(now).unwrap_or(0).max(0);
        response.ttl_warning = Some(format!(
            "session copy expires in {remaining}s; renew before it ends, \
             or measurements after expiry are INVALID"
        ));
    }
    if response.status == 401 {
        transport.refresh()?;
        // Never replay a mutation automatically: its first response may have
        // been lost after the server committed a secret rotation or payment.
        if !replay_safe {
            return Err("invalid: session refreshed; mutation requires reconciliation".into());
        }
        budget.begin_attempt().map_err(str::to_owned)?;
        response = transport.request(&budget.hypothesis_id)?;
        budget.ttl.observe_reply(&response.body, now);
    }
    response.session_valid = transport.canary() && response.session_valid;
    if !response.session_valid {
        return Err("invalid: post-probe session validation failed".into());
    }
    Ok(response)
}

/// Global concurrency limit plus resource-key exclusion for mutations.
/// Acquire the resource first so queued mutations do not occupy all slots.
#[derive(Debug)]
pub struct ProbePool {
    slots: Arc<Semaphore>,
    resources: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

pub struct ProbePermit {
    _slot: OwnedSemaphorePermit,
    _resource: Option<OwnedMutexGuard<()>>,
}

impl Default for ProbePool {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(32)),
            resources: Mutex::new(BTreeMap::new()),
        }
    }
}

impl ProbePool {
    pub fn new(concurrency: usize) -> Result<Self, &'static str> {
        if concurrency == 0 || concurrency > Semaphore::MAX_PERMITS {
            return Err("probe concurrency must be positive and within the semaphore limit");
        }
        Ok(Self {
            slots: Arc::new(Semaphore::new(concurrency)),
            resources: Mutex::new(BTreeMap::new()),
        })
    }

    /// Acquire a write permit for one host: at most one writer per
    /// host is in flight at a time. Reads are unaffected. The measured
    /// failure was a background brute force and foreground probing
    /// writing to the same target concurrently and sharing one rate
    /// limit; serializing writers per host means a second writer
    /// waits for the first instead of both burning the budget
    /// together. The host key is normalized the same way the rate
    /// limiter normalizes it.
    pub async fn acquire_writer(&self, host: &str) -> Result<ProbePermit, String> {
        if host.trim().is_empty() {
            return Err("host required".into());
        }
        self.acquire(Some(&format!("writer:{}", normalize_host_key(host))))
            .await
    }

    pub async fn acquire(&self, mutation_resource: Option<&str>) -> Result<ProbePermit, String> {
        let resource = if let Some(key) = mutation_resource {
            if key.trim().is_empty() {
                return Err("mutation resource key required".into());
            }
            let lock = self
                .resources
                .lock()
                .await
                .entry(key.to_owned())
                .or_default()
                .clone();
            Some(lock.lock_owned().await)
        } else {
            None
        };
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| e.to_string())?;
        Ok(ProbePermit {
            _slot: slot,
            _resource: resource,
        })
    }
}

/// Pacing profile for one host: sustained rate plus a burst allowance.
///
/// The sustained rate is the long-run ceiling; `burst` is how many requests
/// may go out at once after idle. A burst of 1 means no burst at all:
/// strictly one request per `1/rate` interval, which is the historical
/// behaviour of [`HostRateLimiter`] and remains the default.
///
/// No ARTEX reference exists anywhere in this repo (no type, doc, skill or
/// config names it), so no ARTEX-specific rate or burst is assumed here:
/// profiles default to the behaviour the limiter already had, and any
/// per-host override is explicit in the session [`ScopePolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPacingProfile {
    /// Sustained requests per second for this host. Must be positive.
    pub requests_per_second: u32,
    /// How many requests may go out at once after idle. Must be positive.
    pub burst: u32,
}

impl Default for HostPacingProfile {
    fn default() -> Self {
        Self {
            requests_per_second: 10,
            burst: 20,
        }
    }
}

impl HostPacingProfile {
    pub fn new(requests_per_second: u32, burst: u32) -> Result<Self, &'static str> {
        if requests_per_second == 0 {
            return Err("host rate must be positive");
        }
        if burst == 0 {
            return Err("host burst must be positive");
        }
        Ok(Self {
            requests_per_second,
            burst,
        })
    }
}

/// Per-host token bucket: fractional tokens refill at the profile rate,
/// capped at the profile burst.
#[derive(Debug)]
struct HostBucket {
    tokens: f64,
    last_refill: tokio::time::Instant,
}

impl HostBucket {
    fn new(profile: HostPacingProfile) -> Self {
        // Start full: a host seen for the first time may use its burst
        // immediately, then settles to the sustained rate.
        Self {
            tokens: f64::from(profile.burst),
            last_refill: tokio::time::Instant::now(),
        }
    }

    fn refill(&mut self, profile: HostPacingProfile, now: tokio::time::Instant) {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * f64::from(profile.requests_per_second))
                .min(f64::from(profile.burst));
            self.last_refill = now;
        }
    }
}

/// Per-host pacing, independent of global concurrency and mutation exclusion.
///
/// Each host gets a token bucket from its pacing profile (see
/// [`HostPacingProfile`]): tokens refill at the host's sustained rate up to
/// its burst, and a request waits until a token is available. Hosts without
/// an explicit profile use the default profile (10 rps, burst 20;
/// [`HostRateLimiter::new`] builds a burst-of-one profile instead, so
/// callers cannot unleash a queued burst after idle unless a profile
/// explicitly allows it).
#[derive(Debug)]
pub struct HostRateLimiter {
    default_profile: HostPacingProfile,
    profiles: StdMutex<BTreeMap<String, HostPacingProfile>>,
    buckets: StdMutex<BTreeMap<String, Arc<Mutex<HostBucket>>>>,
}

impl Default for HostRateLimiter {
    fn default() -> Self {
        Self {
            default_profile: HostPacingProfile {
                requests_per_second: 10,
                burst: 20,
            },
            profiles: StdMutex::new(BTreeMap::new()),
            buckets: StdMutex::new(BTreeMap::new()),
        }
    }
}

impl HostRateLimiter {
    pub fn new(requests_per_second: u32) -> Result<Self, &'static str> {
        Ok(Self {
            default_profile: HostPacingProfile::new(requests_per_second, 1)?,
            profiles: StdMutex::new(BTreeMap::new()),
            buckets: StdMutex::new(BTreeMap::new()),
        })
    }

    /// Build a limiter with an explicit default profile and per-host
    /// overrides. Hosts absent from `profiles` use `default_profile`.
    pub fn from_profiles(
        default_profile: HostPacingProfile,
        profiles: BTreeMap<String, HostPacingProfile>,
    ) -> Self {
        Self {
            default_profile,
            profiles: StdMutex::new(
                profiles
                    .into_iter()
                    .map(|(host, profile)| (normalize_host_key(&host), profile))
                    .collect(),
            ),
            buckets: StdMutex::new(BTreeMap::new()),
        }
    }

    /// Set (or replace) one host's pacing profile. The host key is
    /// normalized the same way `wait()` normalizes it.
    pub fn set_profile(&self, host: &str, profile: HostPacingProfile) {
        self.profiles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(normalize_host_key(host), profile);
    }

    /// Learn a host's pacing profile from the rate limit the target
    /// itself publishes (`x-ratelimit-limit` per window). The measured
    /// failure (AlphaBench post-mortem, 2026-12-08): a hunt ran a
    /// background brute force concurrently with foreground probing
    /// against a target that publishes "120 requests / 10 s", and the
    /// resulting 429s corrupted detectors into false HITs. The limiter
    /// previously used a fixed profile and never read the published
    /// limit; now a published limit caps the sustained rate and the
    /// burst, so the hunt paces itself to what the target allows
    /// instead of discovering the limit through 429s.
    ///
    /// `requests_per_window` is the published request count and
    /// `window_secs` the window it applies to (10 s when the target
    /// publishes no window). The sustained rate becomes
    /// `ceil(limit / window)` requests per second, and the burst is
    /// capped at the limit so one burst can never exceed a whole
    /// window's allowance.
    pub fn observe_published_limit(&self, host: &str, requests_per_window: u32, window_secs: u64) {
        if requests_per_window == 0 || window_secs == 0 {
            return;
        }
        let rate = requests_per_window
            .div_ceil(u32::try_from(window_secs).unwrap_or(u32::MAX))
            .max(1);
        let current = self.profile_for(host);
        let burst = current.burst.min(requests_per_window).max(1);
        if let Ok(profile) = HostPacingProfile::new(rate, burst) {
            self.set_profile(host, profile);
        }
    }

    /// Learn a host's pacing profile from one response's headers:
    /// `x-ratelimit-limit` (requests per window) and
    /// `x-ratelimit-window` (window in seconds, 10 when absent).
    /// Headers are matched case-insensitively. A response without a
    /// published limit changes nothing.
    pub fn observe_response_headers(&self, host: &str, headers: &BTreeMap<String, String>) {
        let lookup = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        let Some(limit) =
            lookup("x-ratelimit-limit").and_then(|value| value.trim().parse::<u32>().ok())
        else {
            return;
        };
        let window = lookup("x-ratelimit-window")
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(10);
        self.observe_published_limit(host, limit, window);
    }

    /// The profile that governs one host: its explicit profile, or the
    /// default when it has none.
    pub fn profile_for(&self, host: &str) -> HostPacingProfile {
        let key = normalize_host_key(host);
        self.profiles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&key)
            .copied()
            .unwrap_or(self.default_profile)
    }

    pub async fn wait(&self, host: &str) -> Result<(), &'static str> {
        if host.trim().is_empty() {
            return Err("host required");
        }
        let key = normalize_host_key(host);
        let profile = self.profile_for(&key);
        let bucket = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(HostBucket::new(profile))))
            .clone();
        // Reserve a token under the lock, then sleep *without* holding
        // it. The reservation drives the balance negative when the
        // bucket is empty: each concurrent caller sees the debt left
        // by earlier reservations and computes a wait one interval
        // further out, so release times stay spaced exactly as they
        // did when the lock was held across the sleep — but waiters
        // no longer serialize on the mutex (or block `profile_for`
        // style readers of this bucket) for the whole pacing delay,
        // and a cancelled waiter cannot stall the queue behind it.
        // A cancelled reservation still consumes its token: pacing
        // stays conservative, never faster than the profile allows.
        let wait = {
            let mut state = bucket.lock().await;
            let now = tokio::time::Instant::now();
            state.refill(profile, now);
            state.tokens -= 1.0;
            if state.tokens >= 0.0 {
                None
            } else {
                Some(std::time::Duration::from_secs_f64(
                    -state.tokens / f64::from(profile.requests_per_second),
                ))
            }
        };
        if let Some(wait) = wait {
            tokio::time::sleep(wait).await;
        }
        Ok(())
    }
}

fn normalize_host_key(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Persist the secret in the same call that obtains it. An uncertain outcome
/// keeps a durable intent marker, preventing an automatic setup/rotation retry.
pub fn guarded_setup<T: Serialize>(
    directory: &std::path::Path,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    crate::alphacode_core::fs::set_directory_permissions_owner_only(directory)
        .map_err(|e| e.to_string())?;
    let marker = directory.join("setup-started");
    let intent = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|e| format!("setup already attempted or cannot reserve: {e}"))?;
    intent.sync_all().map_err(|e| e.to_string())?;
    let result = operation()?;
    let bytes = serde_json::to_vec(&result).map_err(|e| e.to_string())?;
    super::research_session::write_private_atomic(&directory.join("secret.json"), &bytes)
        .map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn budget() -> ProbeBudget {
        ProbeBudget {
            hypothesis_id: "h1".into(),
            oracle: "owned object changed".into(),
            counter_hypothesis: "normal owner access".into(),
            reopen_condition: "new fixture".into(),
            attempts_max: 2,
            attempts: 0,
            parked: false,
            ttl: Default::default(),
        }
    }
    #[test]
    fn setup_persists_secret_and_rejects_a_second_call() {
        let dir = tempfile::tempdir().unwrap();
        let first = guarded_setup(dir.path(), || Ok("owned-secret".to_owned())).unwrap();
        assert_eq!(first, "owned-secret");
        let saved: String =
            serde_json::from_slice(&std::fs::read(dir.path().join("secret.json")).unwrap())
                .unwrap();
        assert_eq!(saved, first);
        assert!(guarded_setup::<String>(dir.path(), || panic!("must not repeat setup")).is_err());
    }
    #[test]
    fn uncertain_setup_requires_reconciliation() {
        let dir = tempfile::tempdir().unwrap();
        assert!(guarded_setup::<String>(dir.path(), || Err("connection lost".into())).is_err());
        assert!(
            guarded_setup::<String>(dir.path(), || panic!("must not repeat uncertain setup"))
                .is_err()
        );
    }

    #[test]
    fn attempts_are_bounded_and_parked() {
        let mut b = budget();
        assert!(b.begin_attempt().is_ok());
        assert!(b.begin_attempt().is_ok());
        assert!(b.parked);
        assert!(b.begin_attempt().is_err());
        assert_eq!(b.attempts, 2);
    }
    struct Transport {
        calls: usize,
        canary: bool,
    }
    impl ProbeTransport for Transport {
        fn canary(&mut self) -> bool {
            self.canary && self.calls == 0
        }
        fn refresh(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn request(&mut self, _: &str) -> Result<ProbeResponse, String> {
            self.calls += 1;
            Ok(ProbeResponse {
                status: 401,
                headers: BTreeMap::new(),
                body: serde_json::Value::Null,
                session_valid: true,
                ttl_warning: None,
            })
        }
    }
    #[test]
    fn revoked_session_is_never_data() {
        let mut t = Transport {
            calls: 0,
            canary: true,
        };
        assert!(execute_probe(&mut t, &mut budget(), true).is_err());
        assert_eq!(t.calls, 2);
    }
    #[test]
    fn mutations_are_never_automatically_replayed() {
        let mut t = Transport {
            calls: 0,
            canary: true,
        };
        assert!(execute_probe(&mut t, &mut budget(), false).is_err());
        assert_eq!(t.calls, 1);
    }
    #[tokio::test]
    async fn resource_lock_is_held_until_permit_drops() {
        let pool = ProbePool::new(2).unwrap();
        let first = pool.acquire(Some("account-a")).await.unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(10),
                pool.acquire(Some("account-a"))
            )
            .await
            .is_err()
        );
        assert!(pool.acquire(Some("account-b")).await.is_ok());
        drop(first);
        assert!(pool.acquire(Some("account-a")).await.is_ok());
    }

    #[test]
    fn pacing_profile_requires_a_positive_rate_and_burst() {
        assert!(HostPacingProfile::new(0, 1).is_err());
        assert!(HostPacingProfile::new(1, 0).is_err());
        assert!(HostPacingProfile::new(10, 3).is_ok());
        assert_eq!(HostPacingProfile::default().requests_per_second, 10);
        assert_eq!(HostPacingProfile::default().burst, 20);
    }

    #[test]
    fn per_host_profiles_are_looked_up_by_normalized_host() {
        let limiter = HostRateLimiter::from_profiles(
            HostPacingProfile::default(),
            [(
                "api.example.test".to_string(),
                HostPacingProfile::new(5, 2).unwrap(),
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(
            limiter.profile_for("API.Example.Test."),
            HostPacingProfile::new(5, 2).unwrap()
        );
        assert_eq!(
            limiter.profile_for("other.example.test"),
            HostPacingProfile::default()
        );
        limiter.set_profile("new.example.test", HostPacingProfile::new(7, 1).unwrap());
        assert_eq!(
            limiter.profile_for("new.example.test"),
            HostPacingProfile::new(7, 1).unwrap()
        );
    }

    #[tokio::test]
    async fn burst_allows_immediate_requests_then_settles_to_rate() {
        // 10 rps, burst 3: the first three waits are immediate, the fourth
        // waits ~100 ms for the next token. Bounds are loose so a loaded
        // machine does not flake the test.
        let limiter =
            HostRateLimiter::from_profiles(HostPacingProfile::new(10, 3).unwrap(), BTreeMap::new());
        let start = tokio::time::Instant::now();
        for _ in 0..3 {
            limiter.wait("burst.example.test").await.unwrap();
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "burst requests must not wait: {:?}",
            start.elapsed()
        );
        limiter.wait("burst.example.test").await.unwrap();
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(80),
            "fourth request must wait for a refill: {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn default_profile_with_burst_one_paces_every_request() {
        let limiter = HostRateLimiter::new(10).unwrap();
        let start = tokio::time::Instant::now();
        limiter.wait("paced.example.test").await.unwrap();
        limiter.wait("paced.example.test").await.unwrap();
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(80),
            "burst-1 profile must space requests: {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn pacing_is_per_host() {
        // Two waits on one host cost an interval; the other host's first
        // wait is still immediate.
        let limiter = HostRateLimiter::new(10).unwrap();
        limiter.wait("a.example.test").await.unwrap();
        limiter.wait("a.example.test").await.unwrap();
        let start = tokio::time::Instant::now();
        limiter.wait("b.example.test").await.unwrap();
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "another host must not inherit the wait: {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn concurrent_waiters_reserve_spaced_slots_without_holding_the_lock() {
        // Burst 1 at 20 rps: four concurrent waits must release one
        // interval (~50 ms) apart — reservations queue behind each
        // other's debt even though no waiter holds the bucket lock
        // while sleeping. The last release lands ~150 ms out; bounds
        // are loose so a loaded machine does not flake the test.
        let limiter = HostRateLimiter::new(20).unwrap();
        let start = tokio::time::Instant::now();
        let (a, b, c, d) = tokio::join!(
            limiter.wait("queue.example.test"),
            limiter.wait("queue.example.test"),
            limiter.wait("queue.example.test"),
            limiter.wait("queue.example.test"),
        );
        assert!(a.is_ok() && b.is_ok() && c.is_ok() && d.is_ok());
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(120),
            "concurrent waiters must stay spaced: {:?}",
            start.elapsed()
        );
        // The debt is fully repaid once the spaced releases pass: a
        // later wait is paced from the refill, not stuck behind
        // phantom reservations.
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        let start = tokio::time::Instant::now();
        limiter.wait("queue.example.test").await.unwrap();
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "bucket must recover after the queue drains: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn published_limit_caps_rate_and_burst() {
        // The measured case: a target publishing 120 requests / 10 s.
        let limiter = HostRateLimiter::new(1).unwrap();
        limiter.observe_published_limit("limited.example.test", 120, 10);
        assert_eq!(
            limiter.profile_for("limited.example.test"),
            HostPacingProfile::new(12, 1).unwrap()
        );
        // A burst larger than the window's allowance is capped.
        let limiter =
            HostRateLimiter::from_profiles(HostPacingProfile::new(1, 10).unwrap(), BTreeMap::new());
        limiter.observe_published_limit("small.example.test", 5, 10);
        assert_eq!(
            limiter.profile_for("small.example.test"),
            HostPacingProfile::new(1, 5).unwrap()
        );
        // Zero limit or window changes nothing.
        limiter.observe_published_limit("small.example.test", 0, 10);
        limiter.observe_published_limit("small.example.test", 5, 0);
        assert_eq!(
            limiter.profile_for("small.example.test"),
            HostPacingProfile::new(1, 5).unwrap()
        );
    }

    #[test]
    fn published_limit_is_read_from_response_headers() {
        let limiter = HostRateLimiter::new(1).unwrap();
        let mut headers = BTreeMap::new();
        headers.insert("X-RateLimit-Limit".to_string(), "120".to_string());
        headers.insert("X-RateLimit-Window".to_string(), "10".to_string());
        limiter.observe_response_headers("limited.example.test", &headers);
        assert_eq!(
            limiter.profile_for("limited.example.test"),
            HostPacingProfile::new(12, 1).unwrap()
        );
        // No published limit: the profile is untouched.
        let limiter = HostRateLimiter::new(1).unwrap();
        limiter.observe_response_headers("unlimited.example.test", &BTreeMap::new());
        assert_eq!(
            limiter.profile_for("unlimited.example.test"),
            HostPacingProfile::new(1, 1).unwrap()
        );
    }

    #[tokio::test]
    async fn writers_serialize_per_host_but_not_across_hosts() {
        let pool = ProbePool::new(2).unwrap();
        let first = pool.acquire_writer("a.example.test").await.unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(10),
                pool.acquire_writer("a.example.test")
            )
            .await
            .is_err()
        );
        assert!(pool.acquire_writer("b.example.test").await.is_ok());
        drop(first);
        assert!(pool.acquire_writer("a.example.test").await.is_ok());
    }

    #[test]
    fn expired_session_is_never_probed() {
        // The TTL watchdog: a copy whose lifetime ended invalidates
        // the measurement instead of dispatching into an expired copy.
        struct ExpiredTransport;
        impl ProbeTransport for ExpiredTransport {
            fn canary(&mut self) -> bool {
                true
            }
            fn refresh(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn request(&mut self, _: &str) -> Result<ProbeResponse, String> {
                panic!("must not dispatch into an expired session")
            }
        }
        let mut budget = budget();
        budget.ttl.observe_reply(
            &serde_json::json!({"ttl_sec": 60}),
            chrono::Utc::now().timestamp() - 61,
        );
        let mut transport = ExpiredTransport;
        let err = execute_probe(&mut transport, &mut budget, true).unwrap_err();
        assert!(err.contains("session expired"), "{err}");
        assert_eq!(budget.attempts, 0, "no attempt is charged for expiry");
    }

    #[test]
    fn ttl_warning_is_attached_inside_fifteen_minutes() {
        struct WarningTransport;
        impl ProbeTransport for WarningTransport {
            fn canary(&mut self) -> bool {
                true
            }
            fn refresh(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn request(&mut self, _: &str) -> Result<ProbeResponse, String> {
                Ok(ProbeResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: serde_json::json!({"ttl_sec": 60}),
                    session_valid: true,
                    ttl_warning: None,
                })
            }
        }
        // The reply itself carries a 60s lifetime: the warning is due
        // on this very reply because 60s < 15 minutes.
        let mut budget = budget();
        budget.attempts_max = 5;
        let mut transport = WarningTransport;
        let response = execute_probe(&mut transport, &mut budget, true).unwrap();
        assert!(
            response.ttl_warning.is_some(),
            "a 60s lifetime must warn: {response:?}"
        );
    }
}
