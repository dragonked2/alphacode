use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone)]
pub(crate) struct RuntimeModelUnavailability {
    pub(crate) reason: String,
    recorded_at: Instant,
    pub(crate) observed_at: SystemTime,
}

/// Account-scoped live catalog state for one provider family.
///
/// This replaces several parallel globals (available models, fetched time,
/// observed time, last refresh attempt, and in-flight markers) with one explicit
/// service boundary. Persistence still lives in the provider-specific caller so
/// storage paths and schemas remain unchanged during migration.
#[derive(Debug)]
pub(crate) struct ModelCatalogService {
    cache_ttl: Duration,
    retry_interval: Duration,
    runtime_unavailable_ttl: Duration,
    available_models: RwLock<HashMap<String, HashSet<String>>>,
    fetched_at: RwLock<HashMap<String, Instant>>,
    observed_at: RwLock<HashMap<String, SystemTime>>,
    last_attempt: RwLock<HashMap<String, Instant>>,
    in_flight: RwLock<HashMap<String, Instant>>,
    runtime_unavailable_models:
        RwLock<HashMap<String, HashMap<String, RuntimeModelUnavailability>>>,
    revision: RwLock<u64>,
}

/// Maximum time a refresh may stay marked in-flight before it is considered
/// abandoned. A refresh task that hangs or dies without calling
/// `finish_refresh` must not freeze the catalog for that scope forever
/// (observed as "model picker missing newly released models until restart").
const IN_FLIGHT_REFRESH_EXPIRY: Duration = Duration::from_secs(5 * 60);

impl ModelCatalogService {
    pub(crate) fn new(
        cache_ttl: Duration,
        retry_interval: Duration,
        runtime_unavailable_ttl: Duration,
    ) -> Self {
        Self {
            cache_ttl,
            retry_interval,
            runtime_unavailable_ttl,
            available_models: RwLock::new(HashMap::new()),
            fetched_at: RwLock::new(HashMap::new()),
            observed_at: RwLock::new(HashMap::new()),
            last_attempt: RwLock::new(HashMap::new()),
            in_flight: RwLock::new(HashMap::new()),
            runtime_unavailable_models: RwLock::new(HashMap::new()),
            revision: RwLock::new(0),
        }
    }

    pub(crate) fn model_ids(&self, scope: &str) -> Option<Vec<String>> {
        let mut models: Vec<String> = self
            .available_models
            .read()
            .ok()?
            .get(scope)?
            .iter()
            .cloned()
            .collect();
        if models.is_empty() {
            return None;
        }
        models.sort();
        Some(models)
    }

    pub(crate) fn contains_model(&self, scope: &str, model: &str) -> Option<bool> {
        let models = self.available_models.read().ok()?;
        Some(models.get(scope)?.contains(model))
    }

    pub(crate) fn replace_scope_models(
        &self,
        scope: &str,
        models: HashSet<String>,
        observed_at: SystemTime,
    ) -> bool {
        self.replace_scope_models_inner(scope, models, observed_at, Instant::now())
    }

    /// Like [`Self::replace_scope_models`], but for hydrating from a persisted
    /// disk snapshot. The snapshot's `observed_at` age is subtracted from the
    /// freshness clock so an old snapshot does not suppress a live refresh for
    /// a full `cache_ttl` after process start (stale-catalog bug: newly
    /// released models stayed hidden until restart + TTL expiry).
    pub(crate) fn hydrate_scope_models_from_snapshot(
        &self,
        scope: &str,
        models: HashSet<String>,
        observed_at: SystemTime,
    ) -> bool {
        let age = SystemTime::now()
            .duration_since(observed_at)
            .unwrap_or(Duration::ZERO);
        let fetched_at = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
        self.replace_scope_models_inner(scope, models, observed_at, fetched_at)
    }

    fn replace_scope_models_inner(
        &self,
        scope: &str,
        models: HashSet<String>,
        observed_at: SystemTime,
        fetched_at: Instant,
    ) -> bool {
        if models.is_empty() {
            return false;
        }

        let changed = if let Ok(mut available) = self.available_models.write() {
            let changed = available.get(scope) != Some(&models);
            if changed {
                available.insert(scope.to_string(), models);
            }
            changed
        } else {
            return false;
        };
        if let Ok(mut fetched_at_map) = self.fetched_at.write() {
            fetched_at_map.insert(scope.to_string(), fetched_at);
        }
        if let Ok(mut observed_at_map) = self.observed_at.write() {
            observed_at_map.insert(scope.to_string(), observed_at);
        }
        if changed && let Ok(mut revision) = self.revision.write() {
            *revision = revision.wrapping_add(1);
        }
        true
    }

    pub(crate) fn record_runtime_model_unavailable(&self, scope: &str, model: &str, reason: &str) {
        let scope = scope.trim();
        let model = model.trim();
        if scope.is_empty() || model.is_empty() {
            return;
        }
        if let Ok(mut unavailable) = self.runtime_unavailable_models.write() {
            unavailable.entry(scope.to_string()).or_default().insert(
                model.to_string(),
                RuntimeModelUnavailability {
                    reason: reason.trim().to_string(),
                    recorded_at: Instant::now(),
                    observed_at: SystemTime::now(),
                },
            );
        }
    }

    pub(crate) fn runtime_model_unavailability(
        &self,
        scope: &str,
        model: &str,
    ) -> Option<RuntimeModelUnavailability> {
        {
            let unavailable = self.runtime_unavailable_models.read().ok()?;
            let entry = unavailable.get(scope)?.get(model)?;
            if entry.recorded_at.elapsed() <= self.runtime_unavailable_ttl {
                return Some(entry.clone());
            }
        }
        // Only expired entries need an exclusive lock. Recheck after taking
        // it in case another request refreshed the marker in the meantime.
        let mut unavailable = self.runtime_unavailable_models.write().ok()?;
        let models = unavailable.get_mut(scope)?;
        if let Some(entry) = models.get(model)
            && entry.recorded_at.elapsed() <= self.runtime_unavailable_ttl
        {
            return Some(entry.clone());
        }
        models.remove(model);
        if models.is_empty() {
            unavailable.remove(scope);
        }
        None
    }

    pub(crate) fn clear_runtime_model_unavailable(&self, scope: &str, model: &str) {
        if let Ok(mut unavailable) = self.runtime_unavailable_models.write()
            && let Some(models) = unavailable.get_mut(scope)
        {
            models.remove(model);
            if models.is_empty() {
                unavailable.remove(scope);
            }
        }
    }

    pub(crate) fn clear_runtime_model_unavailable_scope(&self, scope: &str) {
        if let Ok(mut unavailable) = self.runtime_unavailable_models.write() {
            unavailable.remove(scope);
        }
    }

    /// Test-only: drop runtime model-unavailability markers for every scope.
    ///
    /// [`Self::clear_runtime_model_unavailable_scope`] is scope-scoped by
    /// design (production must not clear a sibling account's markers), which is
    /// what lets a marker recorded under one account scope survive every later
    /// test that only clears its own. Tests that need a genuinely clean slate
    /// call this instead.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn clear_all_runtime_model_unavailable_for_tests(&self) {
        if let Ok(mut unavailable) = self.runtime_unavailable_models.write() {
            unavailable.clear();
        }
    }

    pub(crate) fn is_fresh(&self, scope: &str) -> bool {
        let fetched_is_fresh = self
            .fetched_at
            .read()
            .ok()
            .and_then(|guard| guard.get(scope).copied())
            .map(|fetched_at| fetched_at.elapsed() <= self.cache_ttl)
            .unwrap_or(false);
        if !fetched_is_fresh {
            return false;
        }
        // `hydrate_scope_models_from_snapshot` backdates `fetched_at` by the
        // snapshot's age, but an `Instant` older than the clock origin
        // (process/system uptime on Windows) is unrepresentable, so that
        // path falls back to "now". The persisted `observed_at` SystemTime
        // still carries the snapshot's true age, so require it to be inside
        // the TTL too; otherwise a stale snapshot would mark the scope fresh
        // and suppress the live refresh it exists to trigger (stale-catalog
        // bug: newly released models stayed hidden until restart + TTL).
        // Live fetches always store `SystemTime::now()` here, so this only
        // diverges for hydrated snapshots.
        self.observed_at
            .read()
            .ok()
            .and_then(|guard| guard.get(scope).copied())
            // `Err` means the persisted timestamp is ahead of the clock
            // (backward clock skew); treat it as not fresh so we refresh
            // rather than trust an unprovable timestamp. Refresh attempts
            // stay rate-limited by `refresh_throttled`.
            .map(|observed_at| {
                observed_at
                    .elapsed()
                    .map(|age| age <= self.cache_ttl)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    pub(crate) fn observed_at(&self, scope: &str) -> Option<SystemTime> {
        self.observed_at
            .read()
            .ok()
            .and_then(|map| map.get(scope).copied())
    }

    pub(crate) fn note_attempt(&self, scope: &str) {
        if let Ok(mut last_attempt) = self.last_attempt.write() {
            last_attempt.insert(scope.to_string(), Instant::now());
        }
    }

    pub(crate) fn refresh_throttled(&self, scope: &str) -> bool {
        self.last_attempt
            .read()
            .ok()
            .and_then(|last_attempt| last_attempt.get(scope).copied())
            .map(|at| at.elapsed() < self.retry_interval)
            .unwrap_or(false)
    }

    pub(crate) fn should_refresh(&self, scope: &str) -> bool {
        self.should_refresh_at(scope, Instant::now())
    }

    fn should_refresh_at(&self, scope: &str, now: Instant) -> bool {
        if self.is_fresh(scope) || self.refresh_throttled(scope) {
            return false;
        }
        self.in_flight
            .read()
            .map(|in_flight| {
                in_flight
                    .get(scope)
                    .map(|started_at| {
                        now.saturating_duration_since(*started_at) > IN_FLIGHT_REFRESH_EXPIRY
                    })
                    .unwrap_or(true)
            })
            .unwrap_or(true)
    }

    pub(crate) fn begin_refresh(&self, scope: &str) -> bool {
        self.begin_refresh_at(scope, Instant::now())
    }

    fn begin_refresh_at(&self, scope: &str, now: Instant) -> bool {
        if !self.should_refresh_at(scope, now) {
            return false;
        }
        let Ok(mut in_flight) = self.in_flight.write() else {
            return false;
        };
        // A concurrent refresh can finish between the optimistic read and
        // acquiring this lock. Recheck freshness and retry throttling before
        // dispatching another provider request for the same scope.
        if self.is_fresh(scope) || self.refresh_throttled(scope) {
            return false;
        }
        match in_flight.get(scope) {
            // Another refresh is genuinely running; back off.
            Some(started_at)
                if now.saturating_duration_since(*started_at) <= IN_FLIGHT_REFRESH_EXPIRY =>
            {
                return false;
            }
            // Stale marker from a hung/abandoned refresh: reclaim the slot so
            // the catalog can self-heal instead of staying frozen.
            Some(_) | None => {
                in_flight.insert(scope.to_string(), now);
            }
        }
        self.note_attempt(scope);
        true
    }

    pub(crate) fn finish_refresh(&self, scope: &str) {
        if let Ok(mut in_flight) = self.in_flight.write() {
            in_flight.remove(scope);
        }
    }

    #[cfg(test)]
    pub(crate) fn revision(&self) -> u64 {
        self.revision.read().map(|revision| *revision).unwrap_or(0)
    }

    /// Test-only: drop all cached scopes and bookkeeping. The catalog services
    /// are process-global statics, so without this a test that hydrates a
    /// scope (e.g. `api-key` -> fixture models) leaks that catalog into every
    /// later test in the same process, breaking model-validation assertions.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn reset_for_tests(&self) {
        if let Ok(mut models) = self.available_models.write() {
            models.clear();
        }
        if let Ok(mut fetched_at) = self.fetched_at.write() {
            fetched_at.clear();
        }
        if let Ok(mut observed_at) = self.observed_at.write() {
            observed_at.clear();
        }
        if let Ok(mut last_attempt) = self.last_attempt.write() {
            last_attempt.clear();
        }
        if let Ok(mut in_flight) = self.in_flight.write() {
            in_flight.clear();
        }
        if let Ok(mut unavailable) = self.runtime_unavailable_models.write() {
            unavailable.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> ModelCatalogService {
        ModelCatalogService::new(
            Duration::from_secs(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
    }

    #[test]
    fn replace_scope_models_updates_catalog_and_revision() {
        let service = service();
        let models = HashSet::from(["gpt-5.5".to_string(), "gpt-5.4".to_string()]);

        assert!(service.replace_scope_models("default", models, SystemTime::now()));

        assert_eq!(
            service.model_ids("default"),
            Some(vec!["gpt-5.4".to_string(), "gpt-5.5".to_string()])
        );
        assert!(service.is_fresh("default"));
        assert_eq!(service.revision(), 1);
    }

    #[test]
    fn identical_refresh_updates_freshness_without_invalidating_catalog() {
        let service = service();
        let models = HashSet::from(["example-model".to_string()]);
        let old = SystemTime::now() - Duration::from_secs(3600);
        assert!(service.hydrate_scope_models_from_snapshot("account", models.clone(), old));
        assert!(!service.is_fresh("account"));
        let revision = service.revision();
        assert!(service.replace_scope_models("account", models, SystemTime::now()));
        assert!(service.is_fresh("account"));
        assert_eq!(service.revision(), revision);
    }

    #[test]
    fn begin_refresh_blocks_duplicate_until_finished_then_retry_throttles() {
        let service = service();

        assert!(service.begin_refresh("default"));
        assert!(!service.begin_refresh("default"));

        service.finish_refresh("default");
        assert!(!service.begin_refresh("default"));
    }

    #[test]
    fn abandoned_in_flight_refresh_expires_and_is_reclaimed() {
        // Zero retry interval so throttling does not mask the in-flight check.
        let service = ModelCatalogService::new(
            Duration::from_secs(60),
            Duration::ZERO,
            Duration::from_secs(60),
        );

        assert!(service.begin_refresh("default"));
        // A live in-flight refresh still blocks a duplicate.
        assert!(!service.begin_refresh("default"));

        // Advance the check's clock instead of subtracting from Instant's
        // origin: Windows runners may have less than ten minutes of uptime.
        let expired_at = Instant::now() + IN_FLIGHT_REFRESH_EXPIRY * 2;

        // The stale marker must not freeze the scope forever: refresh resumes.
        assert!(service.should_refresh_at("default", expired_at));
        assert!(service.begin_refresh_at("default", expired_at));
        // And the reclaimed slot blocks duplicates again.
        assert!(!service.begin_refresh("default"));
    }

    #[test]
    fn hydrating_stale_disk_snapshot_does_not_mark_scope_fresh() {
        let service = service();
        let models = HashSet::from(["gpt-5.5".to_string()]);

        // Snapshot observed well past the 60s cache TTL.
        let observed_at = SystemTime::now() - Duration::from_secs(3600);
        assert!(service.hydrate_scope_models_from_snapshot("default", models, observed_at));

        // Models are available immediately for display...
        assert_eq!(
            service.model_ids("default"),
            Some(vec!["gpt-5.5".to_string()])
        );
        // ...but the scope is not considered fresh, so a live refresh can run.
        assert!(!service.is_fresh("default"));
        assert!(service.should_refresh("default"));
    }

    #[test]
    fn hydrating_recent_disk_snapshot_keeps_scope_fresh() {
        let service = service();
        let models = HashSet::from(["gpt-5.5".to_string()]);

        let observed_at = SystemTime::now() - Duration::from_secs(5);
        assert!(service.hydrate_scope_models_from_snapshot("default", models, observed_at));

        assert!(service.is_fresh("default"));
        assert!(!service.should_refresh("default"));
    }

    #[test]
    fn empty_model_sets_do_not_replace_existing_catalog() {
        let service = service();
        assert!(!service.replace_scope_models("default", HashSet::new(), SystemTime::now()));
        assert_eq!(service.model_ids("default"), None);
        assert_eq!(service.revision(), 0);
    }

    #[test]
    fn runtime_unavailability_is_account_scoped_and_clearable() {
        let service = service();
        service.record_runtime_model_unavailable("default", "gpt-5.5", "quota exceeded");

        let unavailable = service
            .runtime_model_unavailability("default", "gpt-5.5")
            .expect("runtime marker should be present");
        assert_eq!(unavailable.reason, "quota exceeded");
        assert!(
            service
                .runtime_model_unavailability("other", "gpt-5.5")
                .is_none()
        );

        service.clear_runtime_model_unavailable("default", "gpt-5.5");
        assert!(
            service
                .runtime_model_unavailability("default", "gpt-5.5")
                .is_none()
        );
    }

    #[test]
    fn runtime_unavailability_scope_clear_drops_all_models_for_account() {
        let service = service();
        service.record_runtime_model_unavailable("default", "gpt-5.5", "quota exceeded");
        service.record_runtime_model_unavailable("default", "gpt-5.4", "quota exceeded");

        service.clear_runtime_model_unavailable_scope("default");

        assert!(
            service
                .runtime_model_unavailability("default", "gpt-5.5")
                .is_none()
        );
        assert!(
            service
                .runtime_model_unavailability("default", "gpt-5.4")
                .is_none()
        );
    }
}
