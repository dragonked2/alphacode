//! Rolling request budget for optional background work, shared by local
//! Alphacode processes. Files contain timestamps only; names hash the key,
//! never credentials. The OS file lock is released on cancellation/process
//! exit. No lock is held while sleeping or making network calls.
//!
//! Provider requests are deliberately NOT admitted, deferred, or cooled down
//! here. A previous version of this module also kept a per-origin provider
//! ledger: it persisted server `Retry-After` hints as cross-process cooldowns
//! and deferred new requests until they expired (observed in the field as a
//! 3,147-second local lockout that survived API-key changes, because the
//! ledger was keyed by origin, not by key). That mechanism was removed at the
//! user's direction: a provider 429 now surfaces to the caller, whose
//! per-request retry machinery decides what to do, instead of being parked
//! locally. Only the small background-work allowance remains, and it *skips*
//! optional work rather than deferring user requests. Ledger files written by
//! the old version may still carry a `cooldown_until_ms` field; it is no
//! longer read and is dropped on the next save.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Default)]
pub(super) struct Limits {
    minute: usize,
    hour: usize,
}

fn env_limit(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    #[serde(default)]
    starts: Vec<u64>,
}

/// No reservation is made when admission is deferred. A cancelled request
/// after admission may conservatively consume one slot, but cannot send twice.
fn transact(path: &Path, limits: Limits, now_ms: u64) -> Result<Duration> {
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(Duration::from_millis(25)),
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let mut bytes = Vec::new();
    // Bound damaged/untrusted local state before allocating.
    match std::fs::File::open(path) {
        Ok(file) => {
            file.take(4 * 1024 * 1024).read_to_end(&mut bytes)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut ledger: Ledger = if bytes.is_empty() {
        Ledger::default()
    } else {
        serde_json::from_slice(&bytes).context("Invalid provider request budget state")?
    };
    ledger
        .starts
        .retain(|&start| now_ms.saturating_sub(start) < 3_600_000);
    ledger.starts.sort_unstable();
    let mut wait_ms = 0_u64;
    for (limit, window) in [(limits.minute, 60_000_u64), (limits.hour, 3_600_000)] {
        if limit == 0 {
            continue;
        }
        let first_recent = ledger
            .starts
            .partition_point(|&start| now_ms.saturating_sub(start) >= window);
        if ledger.starts.len() - first_recent >= limit {
            wait_ms = wait_ms.max(
                ledger.starts[ledger.starts.len() - limit]
                    .saturating_add(window)
                    .saturating_sub(now_ms),
            );
        }
    }
    if wait_ms > 0 {
        return Ok(Duration::from_millis(wait_ms));
    }
    if limits.minute > 0 || limits.hour > 0 {
        // Bound the ledger even if the configured limits are excessively large.
        if ledger.starts.len() >= 100_000 {
            return Ok(Duration::from_millis(
                ledger.starts[0]
                    .saturating_add(3_600_000)
                    .saturating_sub(now_ms),
            ));
        }
        ledger.starts.push(now_ms);
        save(path, &ledger)?;
    }
    Ok(Duration::ZERO)
}

fn save(path: &Path, ledger: &Ledger) -> Result<()> {
    let bytes = serde_json::to_vec(ledger)?;
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("Budget path has no parent")?)?;
    file.write_all(&bytes)?;
    file.flush()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn ledger_path(key: &str) -> Result<PathBuf> {
    #[cfg(not(test))]
    let root = dirs::cache_dir()
        .context("No local cache directory for provider budgets")?
        .join("alphacode")
        .join("provider-limits");
    // Local-server tests must never modify the user's real quota/cooldowns.
    #[cfg(test)]
    let root = std::env::temp_dir().join(format!(
        "alphacode-provider-budget-tests-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root)?;
    Ok(root.join(format!(
        "{}.json",
        hex::encode(Sha256::digest(key.as_bytes()))
    )))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

async fn shared(key: String, limits: Limits) -> Result<Duration> {
    // No budget configured means no limiting; do not touch the disk at all.
    if limits.minute == 0 && limits.hour == 0 {
        return Ok(Duration::ZERO);
    }
    tokio::task::spawn_blocking(move || {
        let path = ledger_path(&key)?;
        transact(&path, limits, now_ms())
    })
    .await
    .context("Provider budget worker failed")?
}

/// Sidecar callers skip optional work rather than parking a backlog of memory
/// jobs. All backends, clones and local processes share this small allowance.
pub(crate) async fn try_background() -> Result<bool> {
    let limits = Limits {
        minute: env_limit("ALPHACODE_MEMORY_REQUESTS_PER_MINUTE", 12),
        hour: env_limit("ALPHACODE_MEMORY_REQUESTS_PER_HOUR", 120),
    };
    let key = "background-memory".to_string();
    // Sidecar tests already isolate app state with temporary ALPHACODE_HOME.
    #[cfg(test)]
    let key = format!(
        "{key}:{}",
        std::env::var("ALPHACODE_HOME").unwrap_or_default()
    );
    Ok(shared(key, limits).await?.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_windows_share_state_and_release_at_exact_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.json");
        let limits = Limits { minute: 2, hour: 3 };
        assert!(transact(&path, limits, 0).unwrap().is_zero());
        assert!(transact(&path, limits, 1).unwrap().is_zero());
        assert_eq!(
            transact(&path, limits, 2).unwrap(),
            Duration::from_millis(59_998)
        );
        assert!(transact(&path, limits, 60_000).unwrap().is_zero());
        assert_eq!(
            transact(&path, limits, 60_001).unwrap(),
            Duration::from_millis(3_539_999)
        );
        assert!(transact(&path, limits, 3_600_000).unwrap().is_zero());
    }

    #[test]
    fn legacy_cooldown_field_in_ledger_is_ignored() {
        // Regression: ledger files written by the removed provider-cooldown
        // mechanism may carry a `cooldown_until_ms` far in the future (the
        // field observed parking requests for 3,147s across API-key changes).
        // It must never defer admission again: the field is not read, and the
        // next save drops it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.json");
        std::fs::write(&path, br#"{"starts":[],"cooldown_until_ms":9999999999999}"#).unwrap();
        let limits = Limits {
            minute: 12,
            hour: 120,
        };
        assert!(transact(&path, limits, 2000).unwrap().is_zero());
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            !saved.contains("cooldown_until_ms"),
            "legacy cooldown field must be dropped on save: {saved}"
        );
    }

    #[test]
    fn concurrent_admissions_cannot_exceed_shared_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.json");
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    transact(&path, Limits { minute: 1, hour: 0 }, 1000)
                        .unwrap()
                        .is_zero()
                })
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|&allowed| allowed)
                .count(),
            1
        );
    }

    #[test]
    fn subprocess_admission_worker() {
        let Some(path) = std::env::var_os("ALPHACODE_BUDGET_TEST_FILE") else {
            return;
        };
        assert!(
            transact(Path::new(&path), Limits { minute: 1, hour: 0 }, 1000)
                .unwrap()
                .is_zero()
        );
    }

    #[test]
    fn independent_process_reservation_is_visible() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.json");
        let name = format!(
            "{}::subprocess_admission_worker",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env("ALPHACODE_BUDGET_TEST_FILE", &path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            path.exists(),
            "child test did not run: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(
            transact(&path, Limits { minute: 1, hour: 0 }, 1000).unwrap(),
            Duration::from_secs(60)
        );
    }
}
