//! Checkpoint Manager — creates and restores project checkpoints.
//!
//! Checkpoints capture serialized ProjectState, including the coordinator's
//! phase plan. They do not snapshot working-tree files, a separate swarm DAG,
//! live processes, or external side effects. Crash recovery preserves a newer
//! committed state; explicit restore selects a particular snapshot.

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use super::Checkpoint;
use crate::alphacode_app_core::memory_manager::{MemoryManager, ProjectState, atomic_write};

/// Triggers for creating a checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointTrigger {
    PhaseCompleted,
    ImportantDiscovery,
    LargeFileModified,
    TimeInterval,
    BeforeRiskyOperation,
}

/// Checkpoint metadata stored on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointMeta {
    pub checkpoint: Checkpoint,
    pub trigger: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    state: Option<ProjectState>,
}

/// CheckpointManager owns the checkpoints directory and provides create,
/// restore, rollback, and list operations.
pub struct CheckpointManager {
    /// Memory manager (provides root and state).
    memory: MemoryManager,
    /// Checkpoints directory.
    checkpoints_dir: PathBuf,
}

impl CheckpointManager {
    /// Create a new CheckpointManager from a MemoryManager.
    pub fn new(memory: MemoryManager) -> Result<Self> {
        let checkpoints_dir = memory.root().join("checkpoints");
        fs::create_dir_all(&checkpoints_dir)
            .with_context(|| format!("creating checkpoints dir {}", checkpoints_dir.display()))?;
        let manager = Self {
            memory,
            checkpoints_dir,
        };
        if let Ok(Some(state)) = manager.memory.load_state_snapshot() {
            manager.reconcile_index(state)?;
        }
        Ok(manager)
    }

    /// Create a new checkpoint and persist it.
    ///
    /// Stores ProjectState, phase-level task summaries, recorded agent IDs,
    /// and a Git commit reference when available. The Git tree is not copied.
    pub fn create(
        &self,
        phase: &str,
        summary: &str,
        trigger: CheckpointTrigger,
    ) -> Result<Checkpoint> {
        let state = self
            .memory
            .load_state()
            .context("loading state for checkpoint")?;
        let checkpoint = Checkpoint {
            id: super::new_id(),
            phase: phase.to_string(),
            summary: summary.to_string(),
            open_tasks: state.open_tasks(),
            completed_tasks: state.completed_tasks(),
            agent_status: state.active_agents.clone(),
            git_commit: read_git_commit(),
            progress_summary: Some(summary.to_string()),
            created_at: Utc::now(),
        };

        let meta = CheckpointMeta {
            checkpoint: checkpoint.clone(),
            trigger: trigger_label(trigger).to_string(),
            version: 1,
            state: Some(state),
        };

        let path = self.checkpoint_path(&checkpoint.id);
        let json = serde_json::to_vec_pretty(&meta)?;
        atomic_write(&path, &json)
            .with_context(|| format!("writing checkpoint {}", path.display()))?;

        // The checkpoint file is the commit record. The index is rebuilt from
        // committed generations on startup if this secondary write fails.
        if let Err(error) = self.memory.update_state(|state| {
            if !state.checkpoints.contains(&checkpoint.id) {
                state.checkpoints.push(checkpoint.id.clone());
                state.statistics.checkpoints_created =
                    state.statistics.checkpoints_created.saturating_add(1);
            }
        }) {
            crate::alphacode_base::logging::warn(&format!(
                "Checkpoint {} committed, but its index update failed: {error:#}",
                checkpoint.id
            ));
        }

        Ok(checkpoint)
    }

    /// Restore a checkpoint's project state (utility — does not revert files).
    ///
    /// Restore the selected snapshot, even when a newer state file exists.
    /// Files are not reverted. Legacy generations without a snapshot can only
    /// restore the phase of an existing readable state.
    pub fn restore(&self, checkpoint_id: &str) -> Result<Checkpoint> {
        let path = self.checked_checkpoint_path(checkpoint_id)?;
        let meta = Self::read_generation(&path)?;
        let mut state = match meta.state {
            Some(state) => state,
            None => {
                let mut state = self
                    .memory
                    .load_state_snapshot()?
                    .context("Legacy checkpoint has no snapshot and project state is missing")?;
                state.active_phase = Some(meta.checkpoint.phase.clone());
                state
            }
        };
        state.updated_at = Utc::now();
        self.refresh_index(&mut state)?;
        self.memory.save_state(&state)?;

        Ok(meta.checkpoint)
    }

    /// Recover after a crash without discarding a newer committed state.
    /// A readable state file wins; the checkpoint snapshot is the fallback
    /// when that file is missing or corrupt. Explicit `restore` is different.
    pub fn recover(&self, checkpoint_id: &str) -> Result<Checkpoint> {
        let path = self.checked_checkpoint_path(checkpoint_id)?;
        let meta = Self::read_generation(&path)?;
        self.memory.recover_state(meta.state.as_ref(), |state| {
            self.refresh_index(state)?;
            Ok(())
        })?;
        Ok(meta.checkpoint)
    }

    /// Roll back the project to a previous checkpoint.
    ///
    /// Restores the project-state snapshot and returns a Git instruction for
    /// the caller to review/apply. It does not change the Git tree or delete
    /// later checkpoints: those remain available if the proposed rollback is
    /// declined, fails, or needs to be undone.
    pub fn rollback(&self, checkpoint_id: &str) -> Result<(Checkpoint, String)> {
        let checkpoint = self.restore(checkpoint_id)?;
        let rollback_cmd = checkpoint
            .git_commit
            .as_ref()
            .map(|c| format!("git checkout {c}"))
            .unwrap_or_default();

        Ok((checkpoint, rollback_cmd))
    }

    /// Delete a checkpoint file.
    pub fn delete(&self, checkpoint_id: &str) -> Result<bool> {
        let path = self.checked_checkpoint_path(checkpoint_id)?;
        match fs::remove_file(&path) {
            Ok(()) => {
                self.memory
                    .update_state(|state| state.checkpoints.retain(|id| id != checkpoint_id))?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// List valid, committed checkpoint generations.
    pub fn list(&self) -> Result<HashMap<String, CheckpointMeta>> {
        let mut result = HashMap::new();
        if !self.checkpoints_dir.exists() {
            return Ok(result);
        }
        for entry in fs::read_dir(&self.checkpoints_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            if let Ok(meta) = Self::read_generation(&path) {
                result.insert(meta.checkpoint.id.clone(), meta);
            }
        }
        Ok(result)
    }

    /// Get the latest checkpoint.
    pub fn latest(&self) -> Result<Option<Checkpoint>> {
        let all = self.list()?;
        Ok(all
            .into_values()
            .map(|m| m.checkpoint)
            .max_by_key(|c| c.created_at))
    }

    /// Get the best checkpoint to restore after a crash.
    ///
    /// Selects the newest valid checkpoint generation. Git commit references
    /// describe the working tree but do not make an older state snapshot safer
    /// to resume than a newer committed state snapshot.
    pub fn best_for_recovery(&self) -> Result<Option<Checkpoint>> {
        let mut generations = Vec::new();
        if !self.checkpoints_dir.exists() {
            return Ok(None);
        }
        for entry in fs::read_dir(&self.checkpoints_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match Self::read_generation(&path) {
                Ok(meta) if meta.version == 1 && meta.state.is_some() => {
                    generations.push(meta.checkpoint)
                }
                Ok(meta) => crate::alphacode_base::logging::warn(&format!(
                    "Skipping legacy checkpoint {} without a state snapshot during crash recovery",
                    meta.checkpoint.id
                )),
                Err(error) => crate::alphacode_base::logging::warn(&format!(
                    "Skipping unreadable checkpoint generation {} during recovery selection: {error:#}",
                    path.display()
                )),
            }
        }
        generations
            .sort_by(|left, right| (right.created_at, &right.id).cmp(&(left.created_at, &left.id)));
        Ok(generations.into_iter().next())
    }

    fn read_generation(path: &std::path::Path) -> Result<CheckpointMeta> {
        let bytes =
            fs::read(path).with_context(|| format!("reading checkpoint {}", path.display()))?;
        let meta: CheckpointMeta = serde_json::from_slice(&bytes).context("parsing checkpoint")?;
        anyhow::ensure!(
            path.file_stem().and_then(|id| id.to_str()) == Some(&meta.checkpoint.id),
            "Checkpoint ID does not match its filename"
        );
        anyhow::ensure!(
            meta.version == 0 || (meta.version == 1 && meta.state.is_some()),
            "Unsupported or incomplete checkpoint generation"
        );
        Ok(meta)
    }

    fn reconcile_index(&self, mut state: ProjectState) -> Result<()> {
        if self.refresh_index(&mut state)? {
            // The initial snapshot only decides whether reconciliation is
            // needed. Re-read under ownership so newer state is preserved.
            self.memory.try_update_state(|latest| {
                self.refresh_index(latest)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn refresh_index(&self, state: &mut ProjectState) -> Result<bool> {
        let mut generations: Vec<_> = self
            .list()?
            .into_values()
            .map(|meta| meta.checkpoint)
            .collect();
        generations.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        let ids: Vec<_> = generations
            .into_iter()
            .map(|checkpoint| checkpoint.id)
            .collect();
        if ids == state.checkpoints {
            return Ok(false);
        }
        let previous: std::collections::HashSet<_> = state.checkpoints.iter().collect();
        let recovered = ids.iter().filter(|id| !previous.contains(id)).count();
        state.statistics.checkpoints_created = state
            .statistics
            .checkpoints_created
            .saturating_add(u32::try_from(recovered).unwrap_or(u32::MAX));
        state.checkpoints = ids;
        Ok(true)
    }

    fn checked_checkpoint_path(&self, id: &str) -> Result<PathBuf> {
        anyhow::ensure!(
            !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid checkpoint ID"
        );
        Ok(self.checkpoint_path(id))
    }

    fn checkpoint_path(&self, id: &str) -> PathBuf {
        self.checkpoints_dir.join(format!("{id}.json"))
    }
}

/// Extension trait to extract aggregate tasks from ProjectState.
trait ProjectStateExt {
    fn open_tasks(&self) -> Vec<String>;
    fn completed_tasks(&self) -> Vec<String>;
}

impl ProjectStateExt for ProjectState {
    /// Phase-level work from the persisted plan. This does not claim to capture
    /// a separate swarm DAG or every item in TODO.md.
    fn open_tasks(&self) -> Vec<String> {
        self.plan
            .iter()
            .filter(|phase| {
                !matches!(
                    phase.status,
                    crate::alphacode_task_types::project_plan::PhaseStatus::Complete
                        | crate::alphacode_task_types::project_plan::PhaseStatus::Skipped
                )
            })
            .map(|phase| phase.name.clone())
            .collect()
    }

    /// Completed phase-level work; legacy states retain their summary list.
    fn completed_tasks(&self) -> Vec<String> {
        self.completed_phases.clone()
    }
}

fn trigger_label(t: CheckpointTrigger) -> &'static str {
    match t {
        CheckpointTrigger::PhaseCompleted => "phase_completed",
        CheckpointTrigger::ImportantDiscovery => "important_discovery",
        CheckpointTrigger::LargeFileModified => "large_file_modified",
        CheckpointTrigger::TimeInterval => "time_interval",
        CheckpointTrigger::BeforeRiskyOperation => "before_risky_operation",
    }
}

fn read_git_commit() -> Option<String> {
    crate::alphacode_base::platform::helper_command("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_mgr() -> (TempDir, CheckpointManager) {
        let dir = TempDir::new().unwrap();
        let memory = MemoryManager::new(dir.path()).unwrap();
        let mgr = CheckpointManager::new(memory).unwrap();
        (dir, mgr)
    }

    #[test]
    fn explicit_restore_uses_snapshot_but_crash_recovery_keeps_newer_committed_state() {
        let (_dir, mgr) = make_mgr();
        mgr.memory
            .update_state(|state| {
                state.objective = "original objective".into();
                state.active_phase = Some("implement".into());
                state.completed_phases = vec!["design".into()];
                state.active_agents = vec!["worker-original".into()];
            })
            .unwrap();
        let checkpoint = mgr
            .create("implement", "snapshot", CheckpointTrigger::TimeInterval)
            .unwrap();
        mgr.memory
            .update_state(|state| {
                state.objective = "newer committed objective".into();
                state.active_phase = Some("verify".into());
                state.completed_phases.push("implement".into());
                state.active_agents.clear();
            })
            .unwrap();
        mgr.recover(&checkpoint.id).unwrap();
        let recovered = mgr.memory.load_state().unwrap();
        assert_eq!(recovered.objective, "newer committed objective");
        assert_eq!(recovered.active_phase.as_deref(), Some("verify"));
        assert_eq!(recovered.completed_phases, ["design", "implement"]);
        mgr.restore(&checkpoint.id).unwrap();
        let restored = mgr.memory.load_state().unwrap();
        assert_eq!(restored.objective, "original objective");
        assert_eq!(restored.completed_phases, ["design"]);
        assert_eq!(restored.active_agents, ["worker-original"]);
        assert_eq!(restored.active_phase.as_deref(), Some("implement"));
    }

    #[test]
    fn crash_recovery_falls_back_to_snapshot_when_state_is_corrupt() {
        let (dir, mgr) = make_mgr();
        mgr.memory
            .update_state(|state| state.objective = "recover me".into())
            .unwrap();
        let checkpoint = mgr
            .create("phase", "snapshot", CheckpointTrigger::TimeInterval)
            .unwrap();
        fs::write(dir.path().join("STATE.json"), b"{").unwrap();
        mgr.recover(&checkpoint.id).unwrap();
        assert_eq!(mgr.memory.load_state().unwrap().objective, "recover me");
    }

    #[test]
    fn checkpoint_rejects_corrupt_state() {
        let (dir, mgr) = make_mgr();
        fs::write(dir.path().join("STATE.json"), "{invalid").unwrap();
        assert!(
            mgr.create("phase", "summary", CheckpointTrigger::TimeInterval)
                .is_err()
        );
        assert!(mgr.list().unwrap().is_empty());
    }

    #[test]
    fn recovers_committed_generation_after_index_write_is_interrupted() {
        let (dir, mgr) = make_mgr();
        let mut state = mgr.memory.load_state().unwrap();
        state.objective = "Preserve the original objective".into();
        mgr.memory.save_state(&state).unwrap();
        let checkpoint = mgr
            .create("phase", "summary", CheckpointTrigger::TimeInterval)
            .unwrap();

        // Simulate a crash after committing the generation but before replacing STATE.json.
        mgr.memory.save_state(&state).unwrap();
        // Simulate an unrelated damaged generation and an interrupted temporary write.
        fs::write(mgr.checkpoint_path("deadbeef"), b"{").unwrap();
        fs::write(mgr.checkpoints_dir.join(".tmp-checkpoint"), b"{").unwrap();
        let reopened = CheckpointManager::new(MemoryManager::new(dir.path()).unwrap()).unwrap();
        let indexed = reopened.memory.load_state().unwrap();
        assert_eq!(
            indexed.checkpoints.as_slice(),
            std::slice::from_ref(&checkpoint.id)
        );
        assert_eq!(indexed.statistics.checkpoints_created, 1);
        assert_eq!(reopened.latest().unwrap().unwrap().id, checkpoint.id);

        fs::write(dir.path().join("STATE.json"), b"{").unwrap();
        reopened.restore(&checkpoint.id).unwrap();
        let recovered = reopened.memory.load_state().unwrap();
        assert_eq!(recovered.objective, state.objective);
        assert_eq!(recovered.checkpoints, [checkpoint.id]);
    }

    #[test]
    fn restores_objective_after_state_file_is_missing_on_restart() {
        let (dir, mgr) = make_mgr();
        mgr.memory
            .update_state(|state| state.objective = "Recover the exact objective".into())
            .unwrap();
        let checkpoint = mgr
            .create("phase", "summary", CheckpointTrigger::TimeInterval)
            .unwrap();
        fs::remove_file(dir.path().join("STATE.json")).unwrap();

        let reopened = CheckpointManager::new(MemoryManager::new(dir.path()).unwrap()).unwrap();
        reopened.restore(&checkpoint.id).unwrap();
        let state = reopened.memory.load_state().unwrap();
        assert_eq!(state.objective, "Recover the exact objective");
        assert_eq!(state.checkpoints, [checkpoint.id]);
    }

    #[test]
    fn test_create_and_restore() {
        let (_dir, mgr) = make_mgr();
        let cp = mgr
            .create(
                "Phase 1",
                "Architecture complete",
                CheckpointTrigger::PhaseCompleted,
            )
            .unwrap();
        assert_eq!(cp.phase, "Phase 1");

        let restored = mgr.restore(&cp.id).unwrap();
        assert_eq!(restored.id, cp.id);
        assert_eq!(restored.phase, "Phase 1");
    }

    #[test]
    fn test_list() {
        let (_dir, mgr) = make_mgr();
        mgr.create("Phase 1", "Done", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        mgr.create("Phase 2", "Done", CheckpointTrigger::TimeInterval)
            .unwrap();
        let all = mgr.list().unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn test_latest() {
        let (_dir, mgr) = make_mgr();
        mgr.create("Phase 1", "First", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        mgr.create("Phase 2", "Second", CheckpointTrigger::TimeInterval)
            .unwrap();
        let latest = mgr.latest().unwrap().unwrap();
        assert_eq!(latest.phase, "Phase 2");
    }

    #[test]
    fn test_best_for_recovery() {
        let (_dir, mgr) = make_mgr();
        mgr.create("Phase 1", "No commit", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        let best = mgr.best_for_recovery().unwrap();
        assert!(best.is_some());
        // Without a git repo, we still get the latest checkpoint.
        assert_eq!(best.unwrap().phase, "Phase 1");
    }

    #[test]
    fn test_rollback_preserves_future_checkpoints() {
        let (_dir, mgr) = make_mgr();
        let cp1 = mgr
            .create("Phase 1", "Old", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let _cp2 = mgr
            .create("Phase 2", "New", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        assert_eq!(mgr.list().unwrap().len(), 2);

        let _ = mgr.rollback(&cp1.id).unwrap();
        assert_eq!(mgr.list().unwrap().len(), 2);
    }

    #[test]
    fn test_delete() {
        let (_dir, mgr) = make_mgr();
        let cp = mgr
            .create("Phase 1", "Done", CheckpointTrigger::PhaseCompleted)
            .unwrap();
        assert!(mgr.delete(&cp.id).unwrap());
        assert!(!mgr.delete(&cp.id).unwrap());
    }
}
