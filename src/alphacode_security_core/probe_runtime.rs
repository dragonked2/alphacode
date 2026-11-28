//! Target-independent execution guards for hypothesis-driven probes.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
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
    budget.begin_attempt().map_err(str::to_owned)?;
    let mut response = transport.request(&budget.hypothesis_id)?;
    if response.status == 401 {
        transport.refresh()?;
        // Never replay a mutation automatically: its first response may have
        // been lost after the server committed a secret rotation or payment.
        if !replay_safe {
            return Err("invalid: session refreshed; mutation requires reconciliation".into());
        }
        budget.begin_attempt().map_err(str::to_owned)?;
        response = transport.request(&budget.hypothesis_id)?;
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

impl ProbePool {
    pub fn new(concurrency: usize) -> Result<Self, &'static str> {
        if concurrency == 0 {
            return Err("probe concurrency must be positive");
        }
        Ok(Self {
            slots: Arc::new(Semaphore::new(concurrency)),
            resources: Mutex::new(BTreeMap::new()),
        })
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

/// Per-host pacing, independent of global concurrency and mutation exclusion.
/// A burst of one is intentional: callers cannot unleash a queued burst after idle.
pub struct HostRateLimiter {
    interval: std::time::Duration,
    hosts: Mutex<BTreeMap<String, Arc<Mutex<tokio::time::Instant>>>>,
}
impl HostRateLimiter {
    pub fn new(requests_per_second: u32) -> Result<Self, &'static str> {
        if requests_per_second == 0 {
            return Err("host rate must be positive");
        }
        Ok(Self {
            interval: std::time::Duration::from_secs_f64(1.0 / f64::from(requests_per_second)),
            hosts: Mutex::new(BTreeMap::new()),
        })
    }
    pub async fn wait(&self, host: &str) -> Result<(), &'static str> {
        if host.trim().is_empty() {
            return Err("host required");
        }
        let key = host.trim_end_matches('.').to_ascii_lowercase();
        let clock = self
            .hosts
            .lock()
            .await
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(tokio::time::Instant::now())))
            .clone();
        let mut next = clock.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = tokio::time::Instant::now() + self.interval;
        Ok(())
    }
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
}
