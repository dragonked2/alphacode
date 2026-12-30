use super::{ALPHACODE_REPO_SOURCE_STATE, Agent, WORKING_GIT_STATE_CACHE};
use crate::alphacode_app_core::logging;
use crate::alphacode_app_core::session::{EnvSnapshot, GitState};
use chrono::Utc;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EnvSnapshotDetail {
    Minimal,
    Full,
}

/// How long a working-dir git state may be served from cache. The
/// cache previously never expired, so a long-lived process reported
/// the branch/dirty state from its first snapshot forever; 30s keeps
/// repeat snapshots in a burst off the git subprocesses while letting
/// branch switches and commits show up promptly.
const GIT_STATE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Bound on cached working directories. Past the bound the oldest
/// entries are evicted instead of growing for every directory a
/// long-lived process ever snapshots.
const GIT_STATE_CACHE_LIMIT: usize = 64;

/// Insertion times for [`WORKING_GIT_STATE_CACHE`], kept beside it
/// because the cache map itself stores only the state. An entry with
/// no timestamp here (or an expired one) is treated as a miss.
static GIT_STATE_CACHE_TIMES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::time::Instant>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn git_state_cache_fresh(inserted: std::time::Instant, now: std::time::Instant) -> bool {
    now.duration_since(inserted) < GIT_STATE_CACHE_TTL
}

/// Keys to evict so inserting one more entry stays within `limit`:
/// expired entries first, then the oldest, until there is room.
/// `keep` (the key being inserted/refreshed) is never evicted.
fn git_state_cache_evictions(
    times: &std::collections::HashMap<std::path::PathBuf, std::time::Instant>,
    keep: &Path,
    now: std::time::Instant,
    limit: usize,
) -> Vec<std::path::PathBuf> {
    let mut candidates: Vec<(&std::path::PathBuf, &std::time::Instant)> = times
        .iter()
        .filter(|(key, _)| key.as_path() != keep)
        .collect();
    // Expired first, then oldest-first within each class.
    candidates.sort_by_key(|(_, inserted)| (git_state_cache_fresh(**inserted, now), **inserted));
    let excess = times
        .len()
        .saturating_add(usize::from(!times.contains_key(keep)))
        .saturating_sub(limit);
    candidates
        .into_iter()
        .take(excess)
        .map(|(key, _)| key.clone())
        .collect()
}

pub(super) fn cached_git_state_for_dir(
    dir: &Path,
    git_state_for_dir: impl Fn(&Path) -> Option<GitState>,
) -> Option<GitState> {
    let cache_key = dir.to_path_buf();
    let fresh = GIT_STATE_CACHE_TIMES
        .lock()
        .map(|times| {
            times
                .get(&cache_key)
                .is_some_and(|inserted| git_state_cache_fresh(*inserted, std::time::Instant::now()))
        })
        .unwrap_or(false);
    if fresh
        && let Ok(cache) = WORKING_GIT_STATE_CACHE.lock()
        && let Some(state) = cache.get(&cache_key)
    {
        return state.clone();
    }

    let state = git_state_for_dir(dir);
    let now = std::time::Instant::now();
    if let Ok(mut times) = GIT_STATE_CACHE_TIMES.lock() {
        let evictions = git_state_cache_evictions(&times, &cache_key, now, GIT_STATE_CACHE_LIMIT);
        if !evictions.is_empty()
            && let Ok(mut cache) = WORKING_GIT_STATE_CACHE.lock()
        {
            for key in &evictions {
                cache.remove(key);
                times.remove(key);
            }
        }
        times.insert(cache_key.clone(), now);
    }
    if let Ok(mut cache) = WORKING_GIT_STATE_CACHE.lock() {
        cache.insert(cache_key, state.clone());
    }
    state
}

impl Agent {
    /// Set logging context for this agent's session/provider
    pub(super) fn set_log_context(&self) {
        logging::set_session(&self.session.id);
        logging::set_provider_info(self.provider.name(), &self.provider.model());
    }

    /// Record a lightweight environment snapshot for post-mortem debugging
    pub(super) fn log_env_snapshot(&mut self, reason: &str) {
        let snapshot = self.build_env_snapshot(reason, self.env_snapshot_detail());
        self.session.record_env_snapshot(snapshot.clone());
        if !self.session.messages.is_empty() {
            self.persist_session_best_effort("environment snapshot");
        }
        if let Ok(json) = serde_json::to_string(&snapshot) {
            logging::info(&format!("ENV_SNAPSHOT {}", json));
        } else {
            logging::info("ENV_SNAPSHOT {}");
        }
    }

    pub(super) fn env_snapshot_detail(&self) -> EnvSnapshotDetail {
        if self.session.visible_conversation_message_count() == 0 {
            EnvSnapshotDetail::Minimal
        } else {
            EnvSnapshotDetail::Full
        }
    }

    pub(super) fn build_env_snapshot(
        &mut self,
        reason: &str,
        detail: EnvSnapshotDetail,
    ) -> EnvSnapshot {
        let (alphacode_git_hash, alphacode_git_dirty) = match detail {
            EnvSnapshotDetail::Full => ALPHACODE_REPO_SOURCE_STATE.clone(),
            EnvSnapshotDetail::Minimal => (None, None),
        };

        let working_dir = self.session.working_dir.clone();
        let working_git = match detail {
            EnvSnapshotDetail::Full => working_dir.as_deref().and_then(|dir| {
                cached_git_state_for_dir(Path::new(dir), super::utils::git_state_for_dir)
            }),
            EnvSnapshotDetail::Minimal => None,
        };

        EnvSnapshot {
            captured_at: Utc::now(),
            reason: reason.to_string(),
            session_id: self.session.id.clone(),
            working_dir,
            provider: self.provider.name().to_string(),
            model: self.provider.model().to_string(),
            alphacode_version: crate::alphacode_build_meta::version().to_string(),
            alphacode_git_hash,
            alphacode_git_dirty,
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            pid: std::process::id(),
            is_selfdev: self.session.is_self_dev(),
            is_debug: self.session.is_debug,
            is_canary: self.session.is_canary,
            testing_build: self.session.testing_build.clone(),
            working_git,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    #[test]
    fn git_state_cache_expires_at_ttl() {
        let inserted = Instant::now();
        assert!(git_state_cache_fresh(inserted, inserted));
        assert!(git_state_cache_fresh(
            inserted,
            inserted + GIT_STATE_CACHE_TTL - Duration::from_millis(1)
        ));
        assert!(!git_state_cache_fresh(
            inserted,
            inserted + GIT_STATE_CACHE_TTL
        ));
    }

    #[test]
    fn git_state_cache_evictions_bound_the_cache_oldest_first() {
        // All instants built by adding to a base: subtracting from
        // `Instant::now()` can panic on a freshly booted machine.
        let base = Instant::now();
        let now = base + Duration::from_secs(25);
        let mut times: HashMap<PathBuf, Instant> = HashMap::new();
        for index in 0..4 {
            times.insert(
                PathBuf::from(format!("/repo/{index}")),
                base + Duration::from_secs(20 + index),
            );
        }
        // Room available: nothing evicted for a new key.
        assert!(git_state_cache_evictions(&times, Path::new("/repo/new"), now, 8).is_empty());
        // Refreshing an existing key at the limit evicts nothing.
        assert!(git_state_cache_evictions(&times, Path::new("/repo/3"), now, 4).is_empty());
        // A new key at the limit evicts exactly the oldest entry.
        assert_eq!(
            git_state_cache_evictions(&times, Path::new("/repo/new"), now, 4),
            vec![PathBuf::from("/repo/0")]
        );
        // Expired entries go before merely-old fresh ones: at `later`
        // the stale entry is past the TTL while the rest are fresh.
        times.insert(PathBuf::from("/repo/stale"), base);
        let later = base + GIT_STATE_CACHE_TTL + Duration::from_secs(5);
        assert_eq!(
            git_state_cache_evictions(&times, Path::new("/repo/new"), later, 4),
            vec![PathBuf::from("/repo/stale"), PathBuf::from("/repo/0")]
        );
    }
}
