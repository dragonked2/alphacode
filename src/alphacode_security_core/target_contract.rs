//! Per-target knowledge: discovered contracts, persisted across sessions.
//!
//! Measured failure (AlphaBench post-mortem, 2026-12-08): two
//! file-handler contracts — "/download collapses any /-path to its
//! basename" and "the guard is a substring blocklist over
//! alphabench-data, secret.key, state.json, .htaccess" — were
//! discovered, then never exploited, and would have to be
//! rediscovered by the next run. The in-memory `KnowledgeStore`
//! holds vulnerability entries for a session; it does not persist,
//! and it has no place for *target* facts: which directory a handler
//! is rooted in, what a guard blocks, what a loader normalizes.
//!
//! A target contract is that place: one JSON file per engagement
//! directory, keyed by target host, recording the contracts a hunt
//! proved about that target. A later run loads it at hunt start and
//! treats a recorded contract as the starting hypothesis — never as
//! a finding, and never without re-verifying it against the live
//! target (contracts go stale when the target changes).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One proven fact about how a target behaves. Every field is a
/// discovery from live evidence, with the probe that proved it named
/// so a later run can re-verify instead of trusting it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetContract {
    /// The target host this contract is about, e.g. `"127.0.0.1:8099"`.
    pub host: String,
    /// Short name, e.g. `"download handler collapses paths"`.
    pub title: String,
    /// What the target does, in one sentence.
    pub behaviour: String,
    /// The probe that proved it (method + path + decisive parameter),
    /// enough to re-run the exact test.
    pub proved_by: String,
    /// What to try next given this behaviour, if known.
    #[serde(default)]
    pub next_step: Option<String>,
    /// When the contract was recorded (RFC 3339).
    pub recorded_at: String,
}

/// The persisted per-target contract file: one file, many hosts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TargetContractStore {
    /// Contracts by host, in first-recorded order per host.
    #[serde(default)]
    pub contracts: BTreeMap<String, Vec<TargetContract>>,
}

impl TargetContractStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load the store from `path`. A missing file is an empty store;
    /// a corrupt file is an error, never silently empty — a lost
    /// contract file must be noticed, not rediscovered by accident.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("target contract file {} is corrupt: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(e) => Err(format!(
                "cannot read target contract file {}: {e}",
                path.display()
            )),
        }
    }

    /// Save the store to `path`, creating parent directories. The
    /// write is atomic (temp file + rename) so a killed run never
    /// leaves a half-written contract file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("cannot serialize target contracts: {e}"))?;
        super::research_session::write_private_atomic(path, &bytes)
            .map_err(|e| format!("cannot write target contracts to {}: {e}", path.display()))
    }

    /// The conventional path for a store inside an engagement's hunt
    /// directory: `<hunt_dir>/target-contracts.json`.
    pub fn path_for_hunt_dir(hunt_dir: &Path) -> PathBuf {
        hunt_dir.join("target-contracts.json")
    }

    /// Record a contract. A contract with the same host and title
    /// replaces the earlier one (the new probe supersedes it); a new
    /// title appends.
    pub fn upsert(&mut self, contract: TargetContract) {
        let entry = self.contracts.entry(contract.host.clone()).or_default();
        if let Some(existing) = entry.iter_mut().find(|c| c.title == contract.title) {
            *existing = contract;
        } else {
            entry.push(contract);
        }
    }

    /// Contracts recorded for one host, in recorded order.
    pub fn for_host(&self, host: &str) -> &[TargetContract] {
        self.contracts.get(host).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Total contracts across all hosts.
    pub fn count(&self) -> usize {
        self.contracts.values().map(Vec::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract(host: &str, title: &str) -> TargetContract {
        TargetContract {
            host: host.to_string(),
            title: title.to_string(),
            behaviour: "/download collapses any /-path to its basename".to_string(),
            proved_by: "GET /download?file=x/../notes.txt -> notes.txt".to_string(),
            next_step: Some("try backslashes against a real directory".to_string()),
            recorded_at: "2026-12-08T20:00:00Z".to_string(),
        }
    }

    #[test]
    fn missing_file_loads_as_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = TargetContractStore::load(&dir.path().join("missing.json")).unwrap();
        assert_eq!(store.count(), 0);
    }

    #[test]
    fn upsert_appends_and_replaces_by_title() {
        let mut store = TargetContractStore::new();
        store.upsert(contract("127.0.0.1:8099", "download collapses paths"));
        store.upsert(contract("127.0.0.1:8099", "guard is a substring blocklist"));
        assert_eq!(store.count(), 2);
        let mut updated = contract("127.0.0.1:8099", "download collapses paths");
        updated.behaviour = "collapses to basename, backslashes survive".to_string();
        store.upsert(updated);
        assert_eq!(store.count(), 2);
        assert_eq!(
            store.for_host("127.0.0.1:8099")[0].behaviour,
            "collapses to basename, backslashes survive"
        );
    }

    #[test]
    fn save_and_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = TargetContractStore::path_for_hunt_dir(dir.path());
        assert_eq!(path, dir.path().join("target-contracts.json"));
        let mut store = TargetContractStore::new();
        store.upsert(contract("127.0.0.1:8099", "download collapses paths"));
        store.save(&path).unwrap();
        let loaded = TargetContractStore::load(&path).unwrap();
        assert_eq!(loaded.count(), 1);
        assert_eq!(
            loaded.for_host("127.0.0.1:8099")[0].title,
            "download collapses paths"
        );
        assert!(loaded.for_host("other.test").is_empty());
    }

    #[test]
    fn corrupt_file_is_an_error_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target-contracts.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert!(TargetContractStore::load(&path).is_err());
    }
}
