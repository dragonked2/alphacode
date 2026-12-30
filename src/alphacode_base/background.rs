//! Background task execution manager
//!
//! Allows tools to run in the background and notify the agent when complete.
//! Uses file-based storage for crash resilience + event channel for real-time notifications.

use crate::bus::{
    BackgroundTaskCompleted, BackgroundTaskProgress, BackgroundTaskProgressEvent,
    BackgroundTaskProgressSource, BackgroundTaskStatus, Bus, BusEvent,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Instant;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, RwLock, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant as TokioInstant, MissedTickBehavior};

/// Bound how much background task output is loaded into memory at once.
const MAX_BACKGROUND_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

/// How long terminal background-task files are retained before the
/// automatic sweep removes them. Manual `bg cleanup` can still prune
/// sooner; this bound exists so task files cannot accumulate forever on
/// a long-lived install (previously nothing ever swept them unless a
/// human ran cleanup by hand).
const TASK_FILE_RETENTION: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);
/// Total size budget for one task directory. Individual outputs are
/// capped at write time (8 MiB), but the number of tasks is not, so the
/// sweep also removes the oldest terminal files once the directory
/// grows past this budget, down to three quarters of it.
const TASK_DIR_MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Bounded sweep work per pass, so a pathological directory can never
/// stall task creation or manager startup.
const TASK_SWEEP_SCAN_LIMIT: usize = 8192;
const TASK_SWEEP_DELETE_LIMIT: usize = 2048;
/// Minimum interval between opportunistic sweeps triggered by task
/// creation in a long-lived process.
const TASK_SWEEP_INTERVAL_SECS: u64 = 3600;
/// Live background-task concurrency caps. Retention bounds files, but
/// nothing bounded running tasks: model-driven fan-out could accumulate
/// processes/FDs without limit in a long turn. Defaults are generous
/// (swarm workers each get their own session budget); override with
/// ALPHACODE_MAX_BACKGROUND_TASKS / ALPHACODE_MAX_BACKGROUND_TASKS_PER_SESSION
/// (0 disables that cap).
const DEFAULT_MAX_LIVE_BACKGROUND_TASKS: usize = 64;
const DEFAULT_MAX_LIVE_BACKGROUND_TASKS_PER_SESSION: usize = 16;

fn background_task_limit(env_name: &str, fallback: usize) -> usize {
    std::env::var(env_name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(fallback)
}

fn task_status_lock(task_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Weak<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut locks = locks.lock().unwrap_or_else(|error| error.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(task_id).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(task_id.to_string(), Arc::downgrade(&lock));
    lock
}

async fn read_background_output(path: &std::path::Path) -> Option<String> {
    use tokio::io::AsyncReadExt;

    let mut file = fs::File::open(path).await.ok()?;
    let length = file.metadata().await.ok()?.len();
    let mut bytes = Vec::with_capacity(length.min(MAX_BACKGROUND_OUTPUT_BYTES) as usize);
    if length <= MAX_BACKGROUND_OUTPUT_BYTES {
        (&mut file)
            .take(MAX_BACKGROUND_OUTPUT_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > MAX_BACKGROUND_OUTPUT_BYTES {
            bytes.truncate(MAX_BACKGROUND_OUTPUT_BYTES as usize);
            bytes.extend_from_slice(b"\n[alphacode: background output truncated]\n");
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    use tokio::io::AsyncSeekExt;
    use tokio::io::SeekFrom;
    let half = MAX_BACKGROUND_OUTPUT_BYTES / 2;
    (&mut file).take(half).read_to_end(&mut bytes).await.ok()?;
    file.seek(SeekFrom::End(-(half as i64))).await.ok()?;
    let start = bytes.len();
    (&mut file).take(half).read_to_end(&mut bytes).await.ok()?;
    bytes.splice(
        start..start,
        b"\n[alphacode: middle of background output omitted]\n"
            .iter()
            .copied(),
    );
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Output path for a task whose status file is at `status_path`. The
/// output file always sits beside its status file; deriving it from
/// the status location (rather than the manager's primary directory)
/// keeps finalization correct for legacy-directory tasks.
fn output_path_beside_status(status_path: &Path, task_id: &str) -> PathBuf {
    match status_path.parent() {
        Some(parent) => parent.join(format!("{task_id}.output")),
        None => PathBuf::from(format!("{task_id}.output")),
    }
}

mod model;

pub use model::{
    BackgroundCleanupResult, BackgroundTaskEventKind, BackgroundTaskEventRecord,
    BackgroundTaskInfo, BackgroundTaskWaitReason, BackgroundTaskWaitResult,
    RunningBackgroundProgress, TaskResult, TaskStatusFile, format_progress_display,
    format_progress_summary, render_progress_bar,
};
use model::{
    EXIT_MARKER_PREFIX, RunningTask, ensure_task_dir, normalize_delivery, progress_equivalent,
    progress_event_record, progress_wait_reason, push_task_event, task_dir, terminal_event_record,
};

/// Manages background task execution
pub struct BackgroundTaskManager {
    tasks: Arc<RwLock<HashMap<String, RunningTask>>>,
    /// Callers currently blocked in [`BackgroundTaskManager::wait`], per
    /// task id. Registration happens only after the waiter has subscribed
    /// to the bus and observed the task still running, so a nonzero count
    /// is a deterministic rendezvous: a completion after that point is
    /// reported as `Finished`, never `AlreadyFinished`. (The wake flag is
    /// not such a rendezvous — a blocking wait clears it *before* entering
    /// `wait`, so observing `wake=false` proves nothing about whether the
    /// waiter has entered.)
    waiters: Arc<StdMutex<HashMap<String, usize>>>,
    output_dir: PathBuf,
    /// Pre-existing task directory under the platform runtime dir, read
    /// through (never written) so detached tasks started by an older
    /// build remain discoverable after the move to durable storage.
    /// `None` for test managers and when both locations coincide.
    legacy_output_dir: Option<PathBuf>,
    max_live_tasks: usize,
    max_live_tasks_per_session: usize,
}

/// One blocked [`BackgroundTaskManager::wait`] caller; unregisters on
/// drop, including cancellation of the waiting future.
struct WaiterRegistration {
    waiters: Arc<StdMutex<HashMap<String, usize>>>,
    task_id: String,
}

impl Drop for WaiterRegistration {
    fn drop(&mut self) {
        let mut waiters = self
            .waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(count) = waiters.get_mut(&self.task_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                waiters.remove(&self.task_id);
            }
        }
    }
}

impl BackgroundTaskManager {
    /// Create a manager rooted at a specific output directory.
    ///
    /// Primarily for tests; production code should use [`global`].
    pub fn with_output_dir(output_dir: PathBuf) -> Self {
        ensure_task_dir(&output_dir);
        Self {
            tasks: Arc::new(RwLock::new(HashMap::new())),
            waiters: Arc::new(StdMutex::new(HashMap::new())),
            output_dir,
            legacy_output_dir: None,
            max_live_tasks: background_task_limit(
                "ALPHACODE_MAX_BACKGROUND_TASKS",
                DEFAULT_MAX_LIVE_BACKGROUND_TASKS,
            ),
            max_live_tasks_per_session: background_task_limit(
                "ALPHACODE_MAX_BACKGROUND_TASKS_PER_SESSION",
                DEFAULT_MAX_LIVE_BACKGROUND_TASKS_PER_SESSION,
            ),
        }
    }

    /// Override live-task caps (0 disables a cap). Primarily for tests and
    /// embedders with their own resource policy.
    pub fn with_limits(mut self, max_live_tasks: usize, max_live_tasks_per_session: usize) -> Self {
        self.max_live_tasks = max_live_tasks;
        self.max_live_tasks_per_session = max_live_tasks_per_session;
        self
    }

    fn capacity_error(
        &self,
        tasks: &HashMap<String, RunningTask>,
        session_id: &str,
    ) -> Option<String> {
        if self.max_live_tasks > 0 && tasks.len() >= self.max_live_tasks {
            return Some(format!(
                "Background task limit reached: {} live tasks (max {}, ALPHACODE_MAX_BACKGROUND_TASKS). Wait for running tasks to finish or cancel them before starting more.",
                tasks.len(),
                self.max_live_tasks
            ));
        }
        if self.max_live_tasks_per_session > 0 {
            let session_live = tasks
                .values()
                .filter(|task| task.session_id == session_id)
                .count();
            if session_live >= self.max_live_tasks_per_session {
                return Some(format!(
                    "Background task limit reached for this session: {session_live} live tasks (max {}, ALPHACODE_MAX_BACKGROUND_TASKS_PER_SESSION). Wait for running tasks to finish or cancel them before starting more.",
                    self.max_live_tasks_per_session
                ));
            }
        }
        None
    }

    /// Whether a new background task for `session_id` would be admitted.
    pub async fn check_capacity(&self, session_id: &str) -> Result<(), String> {
        let tasks = self.tasks.read().await;
        match self.capacity_error(&tasks, session_id) {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }

    /// Create a new background task manager.
    ///
    /// Task files live under the durable state directory
    /// (`~/.alphacode/state/alphacode-bg-tasks`), not the platform
    /// runtime dir: on Linux the runtime dir is a tmpfs, so uncapped
    /// detached output filled RAM and every task file — including the
    /// status/output pair reload persistence exists to preserve — was
    /// wiped on reboot. `durable_state_dir` still honours
    /// `ALPHACODE_RUNTIME_DIR`/`ALPHACODE_HOME`, so sandboxed runs stay
    /// isolated. The old runtime-dir location is kept as a read-through
    /// legacy directory (and swept on the same terms) so in-flight
    /// detached tasks from an older build are not orphaned by the move.
    pub fn new() -> Self {
        let output_dir = crate::storage::durable_state_dir().join("alphacode-bg-tasks");
        let legacy_output_dir = task_dir();
        let mut manager = Self::with_output_dir(output_dir);
        if legacy_output_dir != manager.output_dir {
            manager.legacy_output_dir = Some(legacy_output_dir);
        }
        manager.sweep_task_files();
        manager
    }

    /// Sweep stale task files from the primary (and legacy) directory
    /// and stamp the opportunistic-sweep throttle.
    fn sweep_task_files(&self) {
        let now = std::time::SystemTime::now();
        let mut removed = sweep_task_dir(
            &self.output_dir,
            now,
            TASK_FILE_RETENTION,
            TASK_DIR_MAX_TOTAL_BYTES,
        );
        if let Some(legacy) = &self.legacy_output_dir {
            removed += sweep_task_dir(legacy, now, TASK_FILE_RETENTION, TASK_DIR_MAX_TOTAL_BYTES);
        }
        if removed > 0 {
            crate::alphacode_logging::info(&format!(
                "[bg] swept {removed} stale background task file(s)"
            ));
        }
        stamp_task_sweep();
    }

    /// Opportunistic sweep on task creation, throttled process-wide so
    /// a long-lived server still prunes without scanning on every task.
    fn maybe_sweep_task_files(&self) {
        if task_sweep_due() {
            self.sweep_task_files();
        }
    }

    /// Generate a unique task ID.
    ///
    /// The old format (last 6 digits of the millisecond timestamp + 4
    /// random base36 chars, only ~1.7M combinations for tasks spawned
    /// in the same millisecond) made collisions realistic when several
    /// processes spawned tasks at once — and a collision meant appending to or truncating
    /// another task's output file. The id now combines the full
    /// millisecond timestamp (kept first so lexical sorting stays
    /// chronological), the process id, a per-process monotonic
    /// counter, and 32 random bits, so ids are unique within a process
    /// by construction and across processes barring pid reuse in the
    /// same millisecond with a matching counter and random draw.
    /// Callers still verify the id is unused on disk via
    /// [`Self::reserve_unique_task_id`], and the detached path creates
    /// its output file with `create_new` as the atomic backstop.
    fn generate_task_id() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(
            "{}-{:x}-{:x}-{:08x}",
            timestamp_ms,
            std::process::id(),
            counter,
            rand::random::<u32>()
        )
    }

    /// Generate a task id whose output/status files do not already
    /// exist (in the primary or legacy directory) and which is not a
    /// live task in this process. Bounded: after a handful of
    /// collisions the last candidate is returned and the caller's
    /// `create_new`/status publication surfaces any real problem
    /// instead of looping forever on a broken directory.
    fn reserve_unique_task_id(&self, live: Option<&HashMap<String, RunningTask>>) -> String {
        let mut candidate = Self::generate_task_id();
        for _ in 0..16 {
            let taken = live.is_some_and(|tasks| tasks.contains_key(&candidate))
                || self.output_path_for(&candidate).exists()
                || self.status_path_for(&candidate).exists()
                || self.legacy_output_dir.as_ref().is_some_and(|legacy| {
                    legacy.join(format!("{candidate}.output")).exists()
                        || legacy.join(format!("{candidate}.status.json")).exists()
                });
            if !taken {
                break;
            }
            candidate = Self::generate_task_id();
        }
        candidate
    }

    pub fn output_path_for(&self, task_id: &str) -> PathBuf {
        self.output_dir.join(format!("{}.output", task_id))
    }

    pub fn status_path_for(&self, task_id: &str) -> PathBuf {
        self.output_dir.join(format!("{}.status.json", task_id))
    }

    fn publish_task_started_activity(
        task_id: &str,
        tool_name: &str,
        display_name: Option<&str>,
        session_id: &str,
        notify: bool,
    ) {
        if !notify {
            return;
        }
        let label = crate::message::background_task_display_label(tool_name, display_name);
        let safe_label = label.replace('`', "'");
        Bus::global().publish(BusEvent::UiActivity(crate::bus::UiActivity::background(
            Some(session_id.to_string()),
            format!(
                "**Background task started** `{}` · `{}`\n\nAlphacode is running this in the background. Progress, checkpoints, and completion will appear here.",
                task_id, safe_label
            ),
            Some(format!("Background task started · {}", label)),
        )));
    }

    fn status_duration_secs(started_at: &str, completed_at: DateTime<Utc>) -> Option<f64> {
        DateTime::parse_from_rfc3339(started_at)
            .ok()
            .and_then(|started| (completed_at - started.with_timezone(&Utc)).to_std().ok())
            .map(|duration| duration.as_secs_f64())
    }

    fn parse_exit_code_from_output(output: &str) -> Option<i32> {
        output.lines().rev().find_map(|line| {
            let trimmed = line.trim();
            let suffix = trimmed.strip_prefix(EXIT_MARKER_PREFIX)?;
            let suffix = suffix.strip_suffix(" ---")?;
            suffix.trim().parse::<i32>().ok()
        })
    }

    async fn read_status_file(&self, path: &std::path::Path) -> Option<TaskStatusFile> {
        let content = fs::read_to_string(path).await.ok()?;
        serde_json::from_str(&content).ok()
    }

    async fn write_status_file(&self, path: &std::path::Path, status: &TaskStatusFile) {
        persist_status_async(path, status).await;
    }

    async fn finalize_detached_status_if_needed(
        &self,
        mut status: TaskStatusFile,
        status_path: &std::path::Path,
    ) -> TaskStatusFile {
        let status_lock = task_status_lock(&status.task_id);
        let _status_guard = status_lock.lock().await;
        let Some(current_status) = self.read_status_file(status_path).await else {
            return status;
        };
        status = current_status;
        if status.status != BackgroundTaskStatus::Running || !status.detached {
            return status;
        }

        let Some(pid) = status.pid else {
            return status;
        };

        let reaped_exit = crate::platform::try_reap_child_process(pid).ok().flatten();

        if reaped_exit.is_none() && crate::platform::is_process_running(pid) {
            return status;
        }

        let output_path = output_path_beside_status(status_path, &status.task_id);
        let output = read_background_output(&output_path)
            .await
            .unwrap_or_default();
        let exit_code = reaped_exit.or_else(|| Self::parse_exit_code_from_output(&output));
        let completed_at = Utc::now();
        let duration_secs = Self::status_duration_secs(&status.started_at, completed_at);
        let final_status = if matches!(exit_code, Some(0)) {
            BackgroundTaskStatus::Completed
        } else {
            BackgroundTaskStatus::Failed
        };
        let final_error = if matches!(final_status, BackgroundTaskStatus::Failed) {
            Some(match exit_code {
                Some(code) => format!("Command exited with code {}", code),
                None => "Detached command exited without a readable exit code".to_string(),
            })
        } else {
            None
        };

        status.status = final_status.clone();
        status.exit_code = exit_code;
        status.error = final_error.clone();
        status.completed_at = Some(completed_at.to_rfc3339());
        status.duration_secs = duration_secs;
        status.pid = Some(pid);
        push_task_event(
            &mut status,
            terminal_event_record(final_status.clone(), exit_code, final_error.as_deref()),
        );

        self.write_status_file(status_path, &status).await;

        let output_preview = if output.len() > 500 {
            format!("{}...", crate::util::truncate_str(&output, 500))
        } else {
            output
        };
        Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
            task_id: status.task_id.clone(),
            tool_name: status.tool_name.clone(),
            display_name: status.display_name.clone(),
            session_id: status.session_id.clone(),
            status: final_status,
            exit_code,
            output_preview,
            output_file: output_path,
            duration_secs: duration_secs.unwrap_or_default(),
            notify: status.notify,
            wake: status.wake,
        }));

        status
    }

    /// True when a non-detached `Running` status file provably belongs to a
    /// process image that no longer exists, so no future can ever finalize it.
    ///
    /// Rules, deliberately conservative because the task dir is shared by
    /// every alphacode process on the machine:
    /// - Terminal, detached, or pid-bearing files are never orphans here
    ///   (detached reconciliation is `finalize_detached_status_if_needed`).
    /// - Files owned by this exact process image are never orphans: the
    ///   initial status file is written before the task lands in the live
    ///   map, so "Running + not in map + my instance" can simply mean the
    ///   task is still bootstrapping.
    /// - Files owned by this PID but a different instance token are orphans:
    ///   an exec-based reload replaced the process image, so the owning
    ///   future is gone even though the PID matches.
    /// - Files owned by another PID are orphans only once that process is
    ///   dead.
    /// - Files without owner metadata (written by older builds) are left
    ///   alone; only the explicit startup sweep in
    ///   [`Self::reconcile_orphaned_tasks`] handles those.
    fn status_is_reconcilable_orphan(status: &TaskStatusFile) -> bool {
        if status.status != BackgroundTaskStatus::Running || status.detached || status.pid.is_some()
        {
            return false;
        }
        let Some(owner_pid) = status.owner_pid else {
            return false;
        };
        if status.owner_instance.as_deref() == Some(model::process_instance_token()) {
            return false;
        }
        if owner_pid == std::process::id() {
            return true;
        }
        !crate::platform::is_process_running(owner_pid)
    }

    /// Finalize an orphaned non-detached `Running` status file as `Failed`.
    ///
    /// The owning process's task future died with the process (crash or
    /// exec-based server reload), so without this the file reads `Running`
    /// forever: `bg list`/`bg status` show a phantom task and `bg wait`
    /// blocks until its timeout.
    async fn finalize_orphaned_status_if_needed(
        &self,
        mut status: TaskStatusFile,
        status_path: &std::path::Path,
    ) -> TaskStatusFile {
        let status_lock = task_status_lock(&status.task_id);
        let _status_guard = status_lock.lock().await;
        let Some(current_status) = self.read_status_file(status_path).await else {
            return status;
        };
        status = current_status;
        if !Self::status_is_reconcilable_orphan(&status) {
            return status;
        }
        // Belt and braces: never rewrite a task this process is executing.
        if self.is_live_task_confirmed(&status.task_id).await {
            return status;
        }

        let completed_at = Utc::now();
        let duration_secs = Self::status_duration_secs(&status.started_at, completed_at);
        let error =
            "Task orphaned: the owning server process exited (reloaded or crashed) before the task finished"
                .to_string();
        status.status = BackgroundTaskStatus::Failed;
        status.exit_code = None;
        status.error = Some(error.clone());
        status.completed_at = Some(completed_at.to_rfc3339());
        status.duration_secs = duration_secs;
        push_task_event(
            &mut status,
            terminal_event_record(BackgroundTaskStatus::Failed, None, Some(&error)),
        );
        self.write_status_file(status_path, &status).await;

        let output_path = output_path_beside_status(status_path, &status.task_id);
        let output = read_background_output(&output_path)
            .await
            .unwrap_or_default();
        let output_preview = if output.len() > 500 {
            format!("{}...", crate::util::truncate_str(&output, 500))
        } else {
            output
        };
        Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
            task_id: status.task_id.clone(),
            tool_name: status.tool_name.clone(),
            display_name: status.display_name.clone(),
            session_id: status.session_id.clone(),
            status: BackgroundTaskStatus::Failed,
            exit_code: None,
            output_preview,
            output_file: output_path,
            duration_secs: duration_secs.unwrap_or_default(),
            notify: status.notify,
            wake: status.wake,
        }));

        status
    }

    /// Startup/reload sweep: mark orphaned non-detached `Running` status
    /// files as `Failed` with a "server reloaded" note.
    ///
    /// Only owner-tagged files are considered, using the liveness rules of
    /// [`Self::status_is_reconcilable_orphan`]. Files without owner metadata
    /// (written by older builds, or by processes that legitimately still run
    /// them) are left untouched: the task dir is shared machine-wide, so
    /// without owner metadata there is no safe way to distinguish a phantom
    /// from another live process's task. Returns how many files were
    /// reconciled.
    pub async fn reconcile_orphaned_tasks(&self) -> usize {
        let mut reconciled = 0;
        let Ok(mut entries) = fs::read_dir(&self.output_dir).await else {
            return reconciled;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(status) = self.read_status_file(&path).await else {
                continue;
            };
            if !Self::status_is_reconcilable_orphan(&status) {
                continue;
            }
            if self.tasks.read().await.contains_key(&status.task_id) {
                continue;
            }
            self.finalize_orphaned_status_if_needed(status, &path).await;
            reconciled += 1;
        }
        reconciled
    }

    pub fn reserve_task_info(&self) -> BackgroundTaskInfo {
        self.maybe_sweep_task_files();
        let task_id = self.reserve_unique_task_id(None);
        let output_file = self.output_path_for(&task_id);
        let status_file = self.status_path_for(&task_id);
        BackgroundTaskInfo {
            task_id,
            output_file,
            status_file,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Detached task registration mirrors persisted status fields and existing call sites"
    )]
    pub async fn register_detached_task(
        &self,
        info: &BackgroundTaskInfo,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        pid: u32,
        started_at: &str,
        notify: bool,
        wake: bool,
    ) {
        let (notify, wake) = normalize_delivery(notify, wake);
        let status = TaskStatusFile {
            task_id: info.task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name,
            session_id: session_id.to_string(),
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            error: None,
            started_at: started_at.to_string(),
            completed_at: None,
            duration_secs: None,
            pid: Some(pid),
            // Detached processes outlive this server, so no in-process owner:
            // reconciliation must never clobber them.
            owner_pid: None,
            owner_instance: None,
            detached: true,
            notify,
            wake,
            progress: None,
            event_history: Vec::new(),
        };
        self.write_status_file(&info.status_file, &status).await;
        Self::publish_task_started_activity(
            &info.task_id,
            tool_name,
            status.display_name.as_deref(),
            session_id,
            notify,
        );
    }

    /// Refuse a new wake:true background job when one is already
    /// running in the same session for the same tool.
    ///
    /// Measured failure (AlphaBench post-mortem, 2026-12-08): a hunt
    /// ran a background brute force concurrently with foreground
    /// probing against one target; both hit the target's 120 req/10s
    /// limit and the 429s corrupted detectors into false "HIT" lines.
    /// A wake:true job resumes the agent on completion, so two of
    /// them against one host race each other and the rate limit.
    /// Serialize instead: wait for the running job, or start the new
    /// one with wake:false. Non-waking jobs are unaffected, and jobs
    /// for other tools or sessions are unaffected — the manager
    /// cannot see the host a job targets, so same-tool in one
    /// session is the enforceable approximation of "same host".
    pub async fn check_wake_overlap(
        &self,
        tool_name: &str,
        session_id: &str,
        wake: bool,
    ) -> Result<(), String> {
        if !wake {
            return Ok(());
        }
        let running = self.list().await;
        if let Some(existing) = running.iter().find(|task| {
            task.session_id == session_id
                && task.tool_name == tool_name
                && task.wake
                && task.status == BackgroundTaskStatus::Running
        }) {
            let display = existing
                .display_name
                .as_deref()
                .unwrap_or(&existing.tool_name);
            let display = if display.chars().count() > 60 {
                display.chars().take(60).collect::<String>()
            } else {
                display.to_string()
            };
            return Err(format!(
                "A wake:true '{tool_name}' background job is already running in this session \
                 (task_id={} name=\"{}\" status=running started={}). \
                 Overlapping wake:true jobs for the same tool can race and hit rate limits. \
                 Check status with `bg action=status task_id={}` or `bg action=list session_only=true`; \
                 wait with `bg action=wait task_id={}`; or start this job with wake:false.",
                existing.task_id, display, existing.started_at, existing.task_id, existing.task_id
            ));
        }
        Ok(())
    }

    /// Spawn a background task
    ///
    /// The `execute_fn` receives the output file path and should write output there.
    /// It returns a TaskResult with exit code and optional error.
    pub async fn spawn<F, Fut>(
        &self,
        tool_name: &str,
        session_id: &str,
        execute_fn: F,
    ) -> BackgroundTaskInfo
    where
        F: FnOnce(PathBuf) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<TaskResult>> + Send,
    {
        self.spawn_with_notify(tool_name, None, session_id, true, false, execute_fn)
            .await
    }

    /// Spawn a background task with explicit notify flag
    pub async fn spawn_with_notify<F, Fut>(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        execute_fn: F,
    ) -> BackgroundTaskInfo
    where
        F: FnOnce(PathBuf) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<TaskResult>> + Send,
    {
        self.maybe_sweep_task_files();
        // Reserve registration before publishing status or launching work.
        // Once launched, insertion must not suspend and detach the task if the
        // caller is cancelled while waiting for this registry.
        let mut tasks = self.tasks.write().await;
        let (notify, wake) = normalize_delivery(notify, wake);
        if let Some(message) = self.capacity_error(&tasks, session_id) {
            // Refused at the manager choke-point: the work never runs, and
            // the refusal is recorded as a terminal Failed task so status,
            // wait, and completion notification all surface the reason
            // instead of a phantom "started" task.
            drop(execute_fn);
            let task_id = self.reserve_unique_task_id(Some(&tasks));
            let output_path = self.output_dir.join(format!("{}.output", task_id));
            let status_path = self.output_dir.join(format!("{}.status.json", task_id));
            let started_at = chrono::Utc::now().to_rfc3339();
            let mut status = TaskStatusFile {
                task_id: task_id.clone(),
                tool_name: tool_name.to_string(),
                display_name: display_name.clone(),
                session_id: session_id.to_string(),
                status: BackgroundTaskStatus::Failed,
                exit_code: None,
                error: Some(message.clone()),
                started_at: started_at.clone(),
                completed_at: Some(started_at),
                duration_secs: Some(0.0),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify,
                wake,
                progress: None,
                event_history: Vec::new(),
            };
            push_task_event(
                &mut status,
                terminal_event_record(BackgroundTaskStatus::Failed, None, Some(message.as_str())),
            );
            ensure_task_dir(&self.output_dir);
            let _ = std::fs::write(&output_path, format!("{message}\n"));
            persist_status_sync(&status_path, &status);
            drop(tasks);
            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: task_id.clone(),
                tool_name: tool_name.to_string(),
                display_name,
                session_id: session_id.to_string(),
                status: BackgroundTaskStatus::Failed,
                exit_code: None,
                output_preview: message,
                output_file: output_path.clone(),
                duration_secs: 0.0,
                notify,
                wake,
            }));
            return BackgroundTaskInfo {
                task_id,
                output_file: output_path,
                status_file: status_path,
            };
        }
        let task_id = self.reserve_unique_task_id(Some(&tasks));
        let output_path = self.output_dir.join(format!("{}.output", task_id));
        let status_path = self.output_dir.join(format!("{}.status.json", task_id));
        let started_at_rfc3339 = chrono::Utc::now().to_rfc3339();

        // Write initial status file
        let initial_status = TaskStatusFile {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: display_name.clone(),
            session_id: session_id.to_string(),
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            error: None,
            started_at: started_at_rfc3339.clone(),
            completed_at: None,
            duration_secs: None,
            pid: None,
            owner_pid: Some(std::process::id()),
            owner_instance: Some(model::process_instance_token().to_string()),
            detached: false,
            notify,
            wake,
            progress: None,
            event_history: Vec::new(),
        };
        persist_status_sync(&status_path, &initial_status);
        Self::publish_task_started_activity(
            &task_id,
            tool_name,
            display_name.as_deref(),
            session_id,
            notify,
        );

        let output_path_clone = output_path.clone();
        let status_path_clone = status_path.clone();
        let task_id_clone = task_id.clone();
        let tool_name_owned = tool_name.to_string();
        let display_name_owned = display_name.clone();
        let session_id_owned = session_id.to_string();
        let started_at = Instant::now();
        let started_at_rfc3339_for_task = started_at_rfc3339.clone();
        let (delivery_flags_tx, delivery_flags_rx) = watch::channel((notify, wake));
        let tasks_for_prune = Arc::clone(&self.tasks);
        let (registered_tx, registered_rx) = tokio::sync::oneshot::channel::<()>();

        // Spawn the background task
        let handle = tokio::spawn(async move {
            let execution_path = output_path_clone.clone();
            let result =
                recover_background_execution(async move { execute_fn(execution_path).await })
                    .await
                    .map(TaskResult::into_terminal);

            let duration_secs = started_at.elapsed().as_secs_f64();
            let (status, exit_code, error) = match &result {
                Ok(task_result) => {
                    let status = task_result.status.clone().unwrap_or_else(|| {
                        if task_result.error.is_some() {
                            BackgroundTaskStatus::Failed
                        } else {
                            BackgroundTaskStatus::Completed
                        }
                    });
                    (status, task_result.exit_code, task_result.error.clone())
                }
                Err(e) => (BackgroundTaskStatus::Failed, None, Some(e.to_string())),
            };

            let (notify_flag, wake_flag) = *delivery_flags_rx.borrow();
            let status_lock = task_status_lock(&task_id_clone);
            let _status_guard = status_lock.lock().await;
            let prior_status = tokio::fs::read_to_string(&status_path_clone)
                .await
                .ok()
                .and_then(|content| serde_json::from_str::<TaskStatusFile>(&content).ok());
            let prior_progress = prior_status
                .as_ref()
                .and_then(|status| status.progress.clone());
            let prior_event_history = prior_status
                .map(|status| status.event_history)
                .unwrap_or_default();

            // Update status file
            let mut final_status = TaskStatusFile {
                task_id: task_id_clone.clone(),
                tool_name: tool_name_owned.clone(),
                display_name: display_name_owned.clone(),
                session_id: session_id_owned.clone(),
                status: status.clone(),
                exit_code,
                error: error.clone(),
                started_at: started_at_rfc3339_for_task,
                completed_at: Some(chrono::Utc::now().to_rfc3339()),
                duration_secs: Some(duration_secs),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_progress,
                event_history: prior_event_history,
            };
            push_task_event(
                &mut final_status,
                terminal_event_record(status.clone(), exit_code, error.as_deref()),
            );
            persist_status_async(&status_path_clone, &final_status).await;

            // Drop this task from the live map now that its terminal status is
            // persisted. Order matters: pruning only after the status-file
            // write keeps "in the live map while the status file says Running"
            // equivalent to "a task future is actually executing", which the
            // run_plan duplicate-driver guard and self-dev build reconciliation
            // rely on. Awaiting registration first means a task that finishes
            // instantly cannot race the insert below and leave a permanent
            // phantom entry in the map.
            let _ = registered_rx.await;
            tasks_for_prune.write().await.remove(&task_id_clone);

            // Read output preview for notification
            let output_preview = read_background_output(&output_path_clone)
                .await
                .map(|s| {
                    if s.len() > 500 {
                        format!("{}...", crate::util::truncate_str(&s, 500))
                    } else {
                        s
                    }
                })
                .unwrap_or_default();

            // Publish completion event to the bus
            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: task_id_clone,
                tool_name: tool_name_owned,
                display_name: display_name_owned,
                session_id: session_id_owned,
                status,
                exit_code,
                output_preview,
                output_file: output_path_clone,
                duration_secs,
                notify: notify_flag,
                wake: wake_flag,
            }));

            result
        });

        // Track the running task
        let running_task = RunningTask {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name,
            session_id: session_id.to_string(),
            status_path: status_path.clone(),
            started_at,
            started_at_rfc3339,
            delivery_flags: delivery_flags_tx,
            handle,
            cancel: None,
            live_output: None,
        };

        tasks.insert(task_id.clone(), running_task);
        drop(tasks);
        let _ = registered_tx.send(());

        BackgroundTaskInfo {
            task_id,
            output_file: output_path,
            status_file: status_path,
        }
    }

    /// Adopt an already-spawned task as a background task.
    /// Used when the user moves a currently-executing tool to background via Alt+B.
    /// The `handle` is an already-running tokio task; we just register it for tracking
    /// and wire up completion notifications.
    pub async fn adopt(
        &self,
        tool_name: &str,
        session_id: &str,
        handle: JoinHandle<Result<crate::alphacode_tool_types::ToolOutput>>,
    ) -> BackgroundTaskInfo {
        // Alt+B hand-offs wake the agent on completion so it resumes work
        // automatically instead of having to poll with `bg wait`.
        self.adopt_with_options(tool_name, None, session_id, true, true, handle)
            .await
    }

    /// Adopt an already-spawned task as a background task, with explicit display
    /// name and delivery flags. Used both for user-initiated handoff (Alt+B) and
    /// for promoting a foreground command that exceeded its timeout but is still
    /// running, so it keeps running and surfaces as a background-task card.
    pub async fn adopt_with_options(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        handle: JoinHandle<Result<crate::alphacode_tool_types::ToolOutput>>,
    ) -> BackgroundTaskInfo {
        self.adopt_with_live_output(
            tool_name,
            display_name,
            session_id,
            (notify, wake),
            handle,
            None,
        )
        .await
    }

    pub(crate) async fn adopt_with_live_output(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        (notify, wake): (bool, bool),
        handle: JoinHandle<Result<crate::alphacode_tool_types::ToolOutput>>,
        live_output: Option<Arc<std::sync::Mutex<String>>>,
    ) -> BackgroundTaskInfo {
        // Until registration owns the task, cancelling this future must abort
        // it rather than detach its raw JoinHandle. Acquire the registry before
        // publishing or spawning the monitor so registration has no await gap.
        struct PendingAdoption(Option<tokio::task::AbortHandle>);
        impl Drop for PendingAdoption {
            fn drop(&mut self) {
                if let Some(handle) = self.0.take() {
                    handle.abort();
                }
            }
        }
        let pending_adoption = PendingAdoption(Some(handle.abort_handle()));
        self.maybe_sweep_task_files();
        let mut tasks = self.tasks.write().await;
        let (notify, wake) = normalize_delivery(notify, wake);
        let task_id = self.reserve_unique_task_id(Some(&tasks));
        let output_path = self.output_dir.join(format!("{}.output", task_id));
        let status_path = self.output_dir.join(format!("{}.status.json", task_id));

        let initial_status = TaskStatusFile {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: display_name.clone(),
            session_id: session_id.to_string(),
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            error: None,
            started_at: chrono::Utc::now().to_rfc3339(),
            completed_at: None,
            duration_secs: None,
            pid: None,
            owner_pid: Some(std::process::id()),
            owner_instance: Some(model::process_instance_token().to_string()),
            detached: false,
            notify,
            wake,
            progress: None,
            event_history: Vec::new(),
        };
        persist_status_sync(&status_path, &initial_status);
        Self::publish_task_started_activity(
            &task_id,
            tool_name,
            display_name.as_deref(),
            session_id,
            notify,
        );

        let output_path_clone = output_path.clone();
        let status_path_clone = status_path.clone();
        let task_id_clone = task_id.clone();
        let tool_name_owned = tool_name.to_string();
        let session_id_owned = session_id.to_string();
        let started_at = Instant::now();
        let started_at_rfc3339 = initial_status.started_at.clone();
        let display_name_owned = initial_status.display_name.clone();
        let (delivery_flags_tx, delivery_flags_rx) = watch::channel((notify, wake));
        let tasks_for_prune = Arc::clone(&self.tasks);
        let (registered_tx, registered_rx) = tokio::sync::oneshot::channel::<()>();
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<String>();

        let wrapper_handle = tokio::spawn(async move {
            // The monitor owns cancellation of the adopted task as well as its
            // result. Aborting only the monitor must never detach tool work.
            let _task_ownership = pending_adoption;
            let mut handle = handle;
            let abort_handle = handle.abort_handle();
            let tool_result = tokio::select! {
                biased;
                result = &mut handle => result.map_err(anyhow::Error::from),
                reason = &mut cancel_rx => {
                    let reason = reason.unwrap_or_else(|_| "Background task cancelled".to_string());
                    // Cancel the underlying task and wait for its future to
                    // drop, so process-tree guards and other `kill_on_drop`
                    // resources are released before this wrapper reports
                    // completion or the server exits.
                    abort_handle.abort();
                    let _ = handle.await;
                    Err(anyhow::anyhow!(reason))
                }
            };
            let duration_secs = started_at.elapsed().as_secs_f64();

            let (status, exit_code, error, output_text) = match tool_result {
                Ok(Ok(output)) => {
                    // A shell tool can return a successful ToolOutput while
                    // reporting a failed child process. Preserve that status
                    // when an in-flight command is adopted via Alt+B or an
                    // automatic foreground handoff.
                    match output
                        .metadata
                        .as_ref()
                        .and_then(|m| m.get("process_exit_code"))
                    {
                        Some(code) => match code.as_i64().and_then(|n| i32::try_from(n).ok()) {
                            Some(0) => (
                                BackgroundTaskStatus::Completed,
                                Some(0),
                                None,
                                output.output,
                            ),
                            Some(code) => (
                                BackgroundTaskStatus::Failed,
                                Some(code),
                                Some(format!("Command exited with code {code}")),
                                output.output,
                            ),
                            None => (
                                BackgroundTaskStatus::Failed,
                                None,
                                Some("Command terminated without an exit code".to_string()),
                                output.output,
                            ),
                        },
                        None => (
                            BackgroundTaskStatus::Completed,
                            Some(0),
                            None,
                            output.output,
                        ),
                    }
                }
                Ok(Err(e)) => (
                    BackgroundTaskStatus::Failed,
                    None,
                    Some(e.to_string()),
                    e.to_string(),
                ),
                Err(e) => (
                    BackgroundTaskStatus::Failed,
                    None,
                    Some(e.to_string()),
                    format!("Task panicked: {}", e),
                ),
            };

            // Task output can contain secrets from the command that produced
            // it: create the file owner-only (0600) instead of the default
            // umask-driven 0644, and tighten a pre-existing file's mode too
            // (mode only applies at creation).
            let mut output_options = tokio::fs::OpenOptions::new();
            output_options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            output_options.mode(0o600);
            if let Ok(mut file) = output_options.open(&output_path_clone).await {
                let _ = file.write_all(output_text.as_bytes()).await;
                drop(file);
                #[cfg(unix)]
                if let Err(error) =
                    crate::alphacode_core::fs::set_permissions_owner_only(&output_path_clone)
                {
                    crate::alphacode_logging::warn(&format!(
                        "Failed to restrict background output file {} to owner-only: {}",
                        output_path_clone.display(),
                        error
                    ));
                }
            }

            let (notify_flag, wake_flag) = *delivery_flags_rx.borrow();
            let status_lock = task_status_lock(&task_id_clone);
            let _status_guard = status_lock.lock().await;
            let prior_status = tokio::fs::read_to_string(&status_path_clone)
                .await
                .ok()
                .and_then(|content| serde_json::from_str::<TaskStatusFile>(&content).ok());
            let prior_progress = prior_status
                .as_ref()
                .and_then(|status| status.progress.clone());
            let prior_event_history = prior_status
                .map(|status| status.event_history)
                .unwrap_or_default();

            let mut final_status = TaskStatusFile {
                task_id: task_id_clone.clone(),
                tool_name: tool_name_owned.clone(),
                display_name: display_name_owned.clone(),
                session_id: session_id_owned.clone(),
                status: status.clone(),
                exit_code,
                error: error.clone(),
                started_at: started_at_rfc3339,
                completed_at: Some(chrono::Utc::now().to_rfc3339()),
                duration_secs: Some(duration_secs),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_progress,
                event_history: prior_event_history,
            };
            push_task_event(
                &mut final_status,
                terminal_event_record(status.clone(), exit_code, error.as_deref()),
            );
            persist_status_async(&status_path_clone, &final_status).await;

            // Prune the live-map entry only after the terminal status file is
            // persisted (and after registration below, so instant completions
            // cannot race the insert and leave a phantom entry).
            let _ = registered_rx.await;
            tasks_for_prune.write().await.remove(&task_id_clone);

            let output_preview = if output_text.len() > 500 {
                format!("{}...", crate::util::truncate_str(&output_text, 500))
            } else {
                output_text
            };

            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: task_id_clone,
                tool_name: tool_name_owned,
                display_name: display_name_owned,
                session_id: session_id_owned,
                status: status.clone(),
                exit_code,
                output_preview,
                output_file: output_path_clone,
                duration_secs,
                notify: notify_flag,
                wake: wake_flag,
            }));

            Ok(TaskResult {
                exit_code,
                error,
                status: Some(status),
            })
        });

        let running_task = RunningTask {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: initial_status.display_name.clone(),
            session_id: session_id.to_string(),
            status_path: status_path.clone(),
            started_at,
            started_at_rfc3339: initial_status.started_at.clone(),
            delivery_flags: delivery_flags_tx,
            handle: wrapper_handle,
            cancel: Some(cancel_tx),
            live_output,
        };

        tasks.insert(task_id.clone(), running_task);
        drop(tasks);
        let _ = registered_tx.send(());

        BackgroundTaskInfo {
            task_id,
            output_file: output_path,
            status_file: status_path,
        }
    }

    /// List all tasks (both running and completed from disk)
    pub async fn list(&self) -> Vec<TaskStatusFile> {
        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // Read all status files from disk, primary directory first so
        // it wins over a legacy entry with the same id.
        let mut dirs = vec![self.output_dir.clone()];
        if let Some(legacy) = &self.legacy_output_dir {
            dirs.push(legacy.clone());
        }
        for dir in dirs {
            if let Ok(mut entries) = fs::read_dir(&dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if path.extension().map(|e| e == "json").unwrap_or(false)
                        && let Some(status) = self.read_status_file(&path).await
                        && seen.insert(status.task_id.clone())
                    {
                        let reconciled =
                            self.finalize_detached_status_if_needed(status, &path).await;
                        let reconciled = self
                            .finalize_orphaned_status_if_needed(reconciled, &path)
                            .await;
                        results.push(reconciled);
                    }
                }
            }
        }

        // Sort by task_id (which includes timestamp)
        results.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        results
    }

    /// Get status of a specific task
    pub async fn status(&self, task_id: &str) -> Option<TaskStatusFile> {
        let status_path = self.status_path_for(task_id);
        if let Some(status) = self.read_status_file(&status_path).await {
            let status = self
                .finalize_detached_status_if_needed(status, &status_path)
                .await;
            return Some(
                self.finalize_orphaned_status_if_needed(status, &status_path)
                    .await,
            );
        }
        // Legacy read-through: a detached task started by an older
        // build still lives in the runtime-dir location.
        let legacy = self.legacy_output_dir.as_ref()?;
        let status_path = legacy.join(format!("{task_id}.status.json"));
        let status = self.read_status_file(&status_path).await?;
        let status = self
            .finalize_detached_status_if_needed(status, &status_path)
            .await;
        Some(
            self.finalize_orphaned_status_if_needed(status, &status_path)
                .await,
        )
    }

    /// Nonblocking liveness observation. None means the registry is busy, not
    /// that the task ended. Only Some(false) proves absence from this registry.
    pub fn try_is_live_task(&self, task_id: &str) -> Option<bool> {
        self.tasks
            .try_read()
            .ok()
            .map(|tasks| tasks.contains_key(task_id))
    }

    /// Conservative admission check for synchronous duplicate-work guards.
    /// Busy registries count as potentially live so contention cannot authorize
    /// a replacement driver or prune its current build request.
    pub fn is_live_task(&self, task_id: &str) -> bool {
        self.try_is_live_task(task_id).unwrap_or(true)
    }

    /// Observe actual registry membership after any writer has completed.
    pub async fn is_live_task_confirmed(&self, task_id: &str) -> bool {
        self.tasks.read().await.contains_key(task_id)
    }

    /// How many callers are currently blocked in [`Self::wait`] on this
    /// task. A waiter registers only after subscribing to the bus and
    /// observing the task still running, so `waiter_count(task_id) > 0`
    /// guarantees a later completion rendezvouses with that waiter
    /// (`Finished`) instead of racing its entry check
    /// (`AlreadyFinished`).
    pub fn waiter_count(&self, task_id: &str) -> usize {
        self.waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(task_id)
            .copied()
            .unwrap_or(0)
    }

    fn register_waiter(&self, task_id: &str) -> WaiterRegistration {
        let mut waiters = self
            .waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *waiters.entry(task_id.to_string()).or_insert(0) += 1;
        WaiterRegistration {
            waiters: Arc::clone(&self.waiters),
            task_id: task_id.to_string(),
        }
    }

    /// Get full output of a task. For a still-running adopted task the
    /// output file does not exist yet — it is written at completion —
    /// so serve the producer's live mirror when it has content; the
    /// file takes over once the task finishes and its entry is pruned.
    pub async fn output(&self, task_id: &str) -> Option<String> {
        {
            let tasks = self.tasks.read().await;
            if let Some(task) = tasks.get(task_id)
                && let Some(live) = &task.live_output
                && let Ok(buffer) = live.lock()
                && !buffer.is_empty()
            {
                return Some(buffer.clone());
            }
        }
        let output_path = self.output_path_for(task_id);
        if let Some(output) = read_background_output(&output_path).await {
            return Some(output);
        }
        let legacy = self.legacy_output_dir.as_ref()?;
        read_background_output(&legacy.join(format!("{task_id}.output"))).await
    }

    /// Wait for a task to finish, emit progress, or reach the caller's maximum wait.
    ///
    /// This combines bus-driven wakeups with a light periodic status reconciliation so
    /// detached tasks, missed broadcast messages, or crash/reload edges still return no
    /// later than `max_wait` and can notice completion without active polling by the agent.
    pub async fn wait(
        &self,
        task_id: &str,
        max_wait: Duration,
        return_on_progress: bool,
    ) -> Option<BackgroundTaskWaitResult> {
        let mut bus_rx = Bus::global().subscribe();
        let initial = self.status(task_id).await?;
        if initial.status != BackgroundTaskStatus::Running {
            return Some(BackgroundTaskWaitResult {
                reason: BackgroundTaskWaitReason::AlreadyFinished,
                task: initial,
                progress_event: None,
                event_record: None,
            });
        }
        if max_wait.is_zero() {
            return Some(BackgroundTaskWaitResult {
                reason: BackgroundTaskWaitReason::Timeout,
                task: initial,
                progress_event: None,
                event_record: None,
            });
        }
        // Register only now: the bus subscription above is live and the
        // task was observed running, so any completion from here is
        // delivered to this waiter as `Finished`. Observers polling
        // `waiter_count` therefore rendezvous deterministically, unlike
        // observers of state a caller sets before entering `wait`.
        let _waiter = self.register_waiter(task_id);

        let mut last_progress = initial.progress.clone();
        let deadline = TokioInstant::now() + max_wait;
        let timeout = tokio::time::sleep_until(deadline);
        tokio::pin!(timeout);
        let mut poll = tokio::time::interval(Duration::from_secs(1));
        poll.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = &mut timeout => {
                    let task = self.status(task_id).await?;
                    let reason = if task.status == BackgroundTaskStatus::Running {
                        BackgroundTaskWaitReason::Timeout
                    } else {
                        BackgroundTaskWaitReason::Finished
                    };
                    return Some(BackgroundTaskWaitResult {
                        reason,
                        task,
                        progress_event: None,
                        event_record: None,
                    });
                }
                _ = poll.tick() => {
                    let task = self.status(task_id).await?;
                    if task.status != BackgroundTaskStatus::Running {
                        return Some(BackgroundTaskWaitResult {
                            reason: BackgroundTaskWaitReason::Finished,
                            task,
                            progress_event: None,
                            event_record: None,
                        });
                    }
                    if return_on_progress && task.progress != last_progress {
                        // The bus is the primary path; this poll exists only so a
                        // missed broadcast still returns the update. Recover the
                        // concrete event when one was recorded, so a caller that
                        // arrived here can still tell what happened.
                        let event_record = task.event_history.last().cloned();
                        return Some(BackgroundTaskWaitResult {
                            reason: progress_wait_reason(event_record.as_ref()),
                            progress_event: progress_event_from_record(event_record.as_ref(), &task),
                            task,
                            event_record,
                        });
                    }
                    last_progress = task.progress.clone();
                }
                event = bus_rx.recv() => {
                    match event {
                        Ok(BusEvent::BackgroundTaskCompleted(event)) if event.task_id == task_id => {
                            // Prefer the persisted record. If it is unavailable,
                            // the event still proves the terminal outcome.
                            let task = self
                                .status(task_id)
                                .await
                                .filter(|status| status.status != BackgroundTaskStatus::Running)
                                .unwrap_or_else(|| terminal_snapshot_from_event(&event));
                            return Some(BackgroundTaskWaitResult {
                                reason: BackgroundTaskWaitReason::Finished,
                                task,
                                progress_event: None,
                                event_record: None,
                            });
                        }
                        Ok(BusEvent::BackgroundTaskProgress(event)) if event.task_id == task_id => {
                            if return_on_progress {
                                // A progress event proves only an observation,
                                // never completion. Missing storage must not
                                // promote unfinished work to a terminal state.
                                let task = self
                                    .status(task_id)
                                    .await
                                    .unwrap_or_else(|| running_snapshot_from_progress(&event));
                                let event_record = task.event_history.last().cloned();
                                return Some(BackgroundTaskWaitResult {
                                    reason: progress_wait_reason(event_record.as_ref()),
                                    task,
                                    progress_event: Some(event),
                                    event_record,
                                });
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let task = self.status(task_id).await?;
                            if task.status != BackgroundTaskStatus::Running {
                                return Some(BackgroundTaskWaitResult {
                                    reason: BackgroundTaskWaitReason::Finished,
                                    task,
                                    progress_event: None,
                                    event_record: None,
                                });
                            }
                            if return_on_progress && task.progress != last_progress {
                                let event_record = task.event_history.last().cloned();
                                return Some(BackgroundTaskWaitResult {
                                    reason: progress_wait_reason(event_record.as_ref()),
                                    progress_event: None,
                                    task,
                                    event_record,
                                });
                            }
                            last_progress = task.progress.clone();
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            let task = self.status(task_id).await?;
                            let reason = if task.status == BackgroundTaskStatus::Running {
                                BackgroundTaskWaitReason::Timeout
                            } else {
                                BackgroundTaskWaitReason::Finished
                            };
                            return Some(BackgroundTaskWaitResult {
                                reason,
                                task,
                                progress_event: None,
                                event_record: None,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Update progress for an existing background task.
    pub async fn update_progress(
        &self,
        task_id: &str,
        progress: BackgroundTaskProgress,
    ) -> Result<Option<TaskStatusFile>> {
        self.update_progress_with_event_kind(task_id, progress, BackgroundTaskEventKind::Progress)
            .await
    }

    /// Record an explicit checkpoint for an existing background task.
    pub async fn update_checkpoint(
        &self,
        task_id: &str,
        progress: BackgroundTaskProgress,
    ) -> Result<Option<TaskStatusFile>> {
        self.update_progress_with_event_kind(task_id, progress, BackgroundTaskEventKind::Checkpoint)
            .await
    }

    async fn update_progress_with_event_kind(
        &self,
        task_id: &str,
        progress: BackgroundTaskProgress,
        event_kind: BackgroundTaskEventKind,
    ) -> Result<Option<TaskStatusFile>> {
        let status_lock = task_status_lock(task_id);
        let _status_guard = status_lock.lock().await;
        let status_path = self.status_path_for(task_id);
        let Some(mut status) = self.read_status_file(&status_path).await else {
            return Ok(None);
        };

        // Late progress is not a state transition and cannot reopen a task.
        if status.status != BackgroundTaskStatus::Running {
            return Ok(Some(status));
        }

        let progress = progress.normalize();
        if let Some(existing) = status.progress.as_ref() {
            if progress_equivalent(existing, &progress) {
                return Ok(Some(status));
            }

            let existing_is_more_determinate = existing.percent.is_some()
                || matches!((existing.current, existing.total), (_, Some(total)) if total > 0);
            let new_is_less_determinate = progress.percent.is_none()
                && !matches!((progress.current, progress.total), (_, Some(total)) if total > 0);
            if existing_is_more_determinate
                && new_is_less_determinate
                && matches!(progress.source, BackgroundTaskProgressSource::ParsedOutput)
            {
                return Ok(Some(status));
            }
        }

        status.progress = Some(progress.clone());
        push_task_event(
            &mut status,
            progress_event_record(event_kind, progress.clone()),
        );
        self.write_status_file(&status_path, &status).await;

        Bus::global().publish(BusEvent::BackgroundTaskProgress(
            BackgroundTaskProgressEvent {
                task_id: status.task_id.clone(),
                tool_name: status.tool_name.clone(),
                display_name: status.display_name.clone(),
                session_id: status.session_id.clone(),
                progress,
            },
        ));

        Ok(Some(status))
    }

    /// Update delivery behavior for an existing background task.
    ///
    /// This supports retroactively enabling notify/wake after the task was already started.
    pub async fn update_delivery(
        &self,
        task_id: &str,
        notify: bool,
        wake: bool,
    ) -> Result<Option<TaskStatusFile>> {
        let status_lock = task_status_lock(task_id);
        let _status_guard = status_lock.lock().await;
        let (notify, wake) = normalize_delivery(notify, wake);
        let status_path = self.status_path_for(task_id);
        let Some(mut status) = self.read_status_file(&status_path).await else {
            return Ok(None);
        };
        // Tell the live task first. A running task reads these flags at
        // finalize time to decide whether its completion wakes the session, so
        // a blocking wait that disarms the wake must have the flag in effect
        // *before* it can observe the disarmed status file and stop waiting.
        // Persisting first left a window where an observer saw `wake=false` in
        // the file and released the task, yet the task's finalize still read
        // the stale `wake=true` flag and republished the wake - the double
        // report the disarm exists to prevent.
        if let Some(task) = self.tasks.read().await.get(task_id) {
            let _ = task.delivery_flags.send((notify, wake));
        }
        status.notify = notify;
        status.wake = wake;
        let event_status = status.status.clone();
        let event_exit_code = status.exit_code;
        let event_progress = status.progress.clone();
        push_task_event(
            &mut status,
            BackgroundTaskEventRecord {
                kind: BackgroundTaskEventKind::DeliveryUpdated,
                timestamp: Utc::now().to_rfc3339(),
                message: Some(format!("notify={}, wake={}", notify, wake)),
                status: Some(event_status),
                exit_code: event_exit_code,
                progress: event_progress,
            },
        );
        self.write_status_file(&status_path, &status).await;

        Ok(Some(status))
    }

    /// Cancel a running task
    pub async fn cancel(&self, task_id: &str) -> Result<bool> {
        self.cancel_with_grace(task_id, std::time::Duration::from_millis(400))
            .await
    }

    /// Cancel a running task, allowing detached processes a configurable grace period
    /// between TERM and KILL on Unix.
    pub async fn cancel_with_grace(
        &self,
        task_id: &str,
        _graceful_timeout: std::time::Duration,
    ) -> Result<bool> {
        let task = {
            let mut tasks = self.tasks.write().await;
            tasks.remove(task_id)
        };
        if let Some(task) = task {
            let RunningTask {
                task_id,
                tool_name,
                display_name,
                session_id,
                status_path,
                started_at,
                started_at_rfc3339,
                delivery_flags,
                handle,
                cancel,
                ..
            } = task;

            if let Some(cancel) = cancel {
                // Adopted work is owned by its wrapper. Signal that wrapper so
                // it aborts and awaits the actual tool future, persists the
                // terminal result, and publishes the completion event. Aborting
                // the wrapper directly would detach the underlying tool work.
                let _ = cancel.send("Cancelled by user".to_string());
                let _ = handle.await;
                return Ok(true);
            }

            // Manager-owned work is the tracked task itself. Await its abort
            // before persisting a terminal status so callers never observe a
            // failed cancellation while the work is still being torn down.
            handle.abort();
            let _ = handle.await;

            // Update status file
            let (notify_flag, wake_flag) = *delivery_flags.borrow();
            let status_lock = task_status_lock(&task_id);
            let _status_guard = status_lock.lock().await;
            let prior_status = tokio::fs::read_to_string(&status_path)
                .await
                .ok()
                .and_then(|content| serde_json::from_str::<TaskStatusFile>(&content).ok());
            let prior_progress = prior_status
                .as_ref()
                .and_then(|status| status.progress.clone());
            let prior_event_history = prior_status
                .map(|status| status.event_history)
                .unwrap_or_default();
            let mut final_status = TaskStatusFile {
                task_id,
                tool_name,
                display_name,
                session_id,
                status: BackgroundTaskStatus::Failed,
                exit_code: None,
                error: Some("Cancelled by user".to_string()),
                started_at: started_at_rfc3339,
                completed_at: Some(chrono::Utc::now().to_rfc3339()),
                duration_secs: Some(started_at.elapsed().as_secs_f64()),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_progress,
                event_history: prior_event_history,
            };
            let event_status = final_status.status.clone();
            let event_exit_code = final_status.exit_code;
            let event_error = final_status.error.clone();
            push_task_event(
                &mut final_status,
                terminal_event_record(event_status, event_exit_code, event_error.as_deref()),
            );
            persist_status_async(&status_path, &final_status).await;

            let output_file = self.output_path_for(&final_status.task_id);
            let output_preview = read_background_output(&output_file)
                .await
                .map(|output| {
                    if output.len() > 500 {
                        format!("{}...", crate::util::truncate_str(&output, 500))
                    } else {
                        output
                    }
                })
                .unwrap_or_default();
            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: final_status.task_id.clone(),
                tool_name: final_status.tool_name.clone(),
                display_name: final_status.display_name.clone(),
                session_id: final_status.session_id.clone(),
                status: final_status.status.clone(),
                exit_code: final_status.exit_code,
                output_preview,
                output_file,
                duration_secs: final_status.duration_secs.unwrap_or_default(),
                notify: final_status.notify,
                wake: final_status.wake,
            }));

            Ok(true)
        } else {
            let status_path = self.status_path_for(task_id);
            let Some(mut status) = self.read_status_file(&status_path).await else {
                return Ok(false);
            };
            status = self
                .finalize_detached_status_if_needed(status, &status_path)
                .await;
            if status.status != BackgroundTaskStatus::Running || !status.detached {
                return Ok(false);
            }

            // A status file on disk is untrusted input for the purpose of a
            // *kill*. The pid below is read straight out of a JSON file, and
            // Windows recycles pids freely: if the process that owned this
            // task died before finalizing (server stop --force, OOM, power
            // loss) the file stays `Running`, its pid exits, and the OS hands
            // that number to some unrelated long-lived process — a browser, a
            // database, a CI agent.
            //
            // `finalize_detached_status_if_needed` makes this worse rather
            // than better: it calls `is_process_running(pid)`, which now
            // returns true for the *wrong* process and so confirms the status
            // is still live.
            //
            // `TaskStatusFile` already carries `owner_pid` / `owner_instance`
            // for exactly this discrimination (see `background/model.rs`), and
            // `status_is_reconcilable_orphan` consults them — this is the one
            // path that did not. Refuse any status file this process image
            // cannot vouch for, rather than `taskkill /T /F`-ing a pid we
            // merely read.
            if status.owner_instance.as_deref() != Some(model::process_instance_token()) {
                crate::logging::warn(&format!(
                    "[bg] refusing to cancel task {task_id}: status file was written by a \
                     different process image (owner_pid={:?}, owner_instance={:?}); its pid may \
                     since have been recycled",
                    status.owner_pid, status.owner_instance
                ));
                return Ok(false);
            }

            let Some(pid) = status.pid else {
                return Ok(false);
            };

            #[cfg(unix)]
            {
                if let Err(error) =
                    crate::platform::signal_detached_process_group(pid, libc::SIGTERM)
                    && crate::platform::is_detached_process_group_running(pid)
                {
                    return Err(error.into());
                }
                tokio::time::sleep(_graceful_timeout).await;
                if crate::platform::is_detached_process_group_running(pid)
                    && let Err(error) =
                        crate::platform::signal_detached_process_group(pid, libc::SIGKILL)
                    && crate::platform::is_detached_process_group_running(pid)
                {
                    return Err(error.into());
                }
            }
            #[cfg(windows)]
            {
                // 15 = SIGTERM: graceful exit request + grace period on
                // Windows, force-kill only if it is still alive after.
                // (The caller's graceful timeout is honored inside the
                // platform layer on this path.)
                if let Err(error) = crate::platform::signal_detached_process_group(pid, 15)
                    && crate::platform::is_process_running(pid)
                {
                    return Err(error.into());
                }
            }

            let status_lock = task_status_lock(&status.task_id);
            let _status_guard = status_lock.lock().await;
            let Some(mut status) = self.read_status_file(&status_path).await else {
                return Ok(false);
            };
            if status.status != BackgroundTaskStatus::Running || !status.detached {
                return Ok(false);
            }
            let completed_at = Utc::now();
            status.status = BackgroundTaskStatus::Failed;
            status.exit_code = None;
            status.error = Some("Cancelled by user".to_string());
            status.completed_at = Some(completed_at.to_rfc3339());
            status.duration_secs = Self::status_duration_secs(&status.started_at, completed_at);
            let event_status = status.status.clone();
            let event_exit_code = status.exit_code;
            let event_error = status.error.clone();
            push_task_event(
                &mut status,
                terminal_event_record(event_status, event_exit_code, event_error.as_deref()),
            );
            self.write_status_file(&status_path, &status).await;
            let output_file = self.output_path_for(&status.task_id);
            let output_preview = read_background_output(&output_file)
                .await
                .map(|output| {
                    if output.len() > 500 {
                        format!("{}...", crate::util::truncate_str(&output, 500))
                    } else {
                        output
                    }
                })
                .unwrap_or_default();
            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: status.task_id.clone(),
                tool_name: status.tool_name.clone(),
                display_name: status.display_name.clone(),
                session_id: status.session_id.clone(),
                status: status.status.clone(),
                exit_code: status.exit_code,
                output_preview,
                output_file,
                duration_secs: status.duration_secs.unwrap_or_default(),
                notify: status.notify,
                wake: status.wake,
            }));
            Ok(true)
        }
    }

    /// Abort every live in-process task before an exec-based server reload.
    ///
    /// `exec` replaces the process image without running destructors, so
    /// without this the spawned task futures simply vanish: their
    /// `kill_on_drop` children (e.g. cargo builds) are never killed and keep
    /// running orphaned, and their status files stay `Running` until the next
    /// process's reconcile sweep happens to notice. Aborting the handles here
    /// drops the futures (killing children) and persisting a terminal
    /// `Failed` status makes the interruption deterministic and immediately
    /// visible to `bg wait`/`bg status` and self-dev queue reconciliation.
    ///
    /// Returns the number of tasks finalized.
    pub async fn abort_live_tasks_for_reload(&self) -> usize {
        self.abort_live_tasks(
            "Interrupted by server reload: the owning server process was replaced before the task finished",
        )
        .await
    }

    /// Abort every live in-process task before the server process exits.
    ///
    /// A normal process exit (or `std::process::exit`) runs no task
    /// destructors, so running background commands would otherwise keep their
    /// child process trees alive and leave their status files `Running` until
    /// the next server startup happens to reconcile them.
    ///
    /// Returns the number of tasks finalized.
    pub async fn abort_live_tasks_for_shutdown(&self) -> usize {
        self.abort_live_tasks(
            "Interrupted by server shutdown: the owning server process exited before the task finished",
        )
        .await
    }

    async fn abort_live_tasks(&self, reason: &str) -> usize {
        let tasks: Vec<RunningTask> = {
            let mut map = self.tasks.write().await;
            map.drain().map(|(_, task)| task).collect()
        };
        let mut finalized = 0;

        for task in tasks {
            let cancel_requested = task.cancel.is_some();
            if let Some(cancel) = task.cancel {
                // Adopted tasks own their underlying tool future inside a
                // wrapper. Signal the wrapper so it can cancel and await that
                // future (dropping process-tree guards) before the wrapper
                // writes its terminal status; aborting only the wrapper would
                // leave the underlying future's cancellation asynchronous.
                let _ = cancel.send(reason.to_string());
            } else {
                task.handle.abort();
            }
            // Wait (bounded) for the aborted/cancelled future to actually
            // drop, so kill_on_drop children and process-tree guards run
            // before the upcoming exec or process exit.
            let _ = tokio::time::timeout(Duration::from_secs(2), task.handle).await;

            let status_lock = task_status_lock(&task.task_id);
            let _status_guard = status_lock.lock().await;
            let (notify_flag, wake_flag) = *task.delivery_flags.borrow();
            let prior_status = self.read_status_file(&task.status_path).await;
            // If the task won the race and finished naturally, keep its real
            // terminal status instead of stamping it as interrupted. A task
            // whose wrapper reported our cancellation reason is a finalized
            // cancellation, not a natural completion.
            if let Some(status) = prior_status.as_ref()
                && status.status != BackgroundTaskStatus::Running
            {
                if cancel_requested && status.error.as_deref() == Some(reason) {
                    finalized += 1;
                }
                continue;
            }
            let error = reason.to_string();
            let mut final_status = TaskStatusFile {
                task_id: task.task_id,
                tool_name: task.tool_name,
                display_name: prior_status
                    .as_ref()
                    .and_then(|status| status.display_name.clone())
                    .or(task.display_name),
                session_id: task.session_id,
                status: BackgroundTaskStatus::Failed,
                exit_code: None,
                error: Some(error.clone()),
                started_at: task.started_at_rfc3339,
                completed_at: Some(chrono::Utc::now().to_rfc3339()),
                duration_secs: Some(task.started_at.elapsed().as_secs_f64()),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_status
                    .as_ref()
                    .and_then(|status| status.progress.clone()),
                event_history: prior_status
                    .map(|status| status.event_history)
                    .unwrap_or_default(),
            };
            push_task_event(
                &mut final_status,
                terminal_event_record(BackgroundTaskStatus::Failed, None, Some(&error)),
            );
            self.write_status_file(&task.status_path, &final_status)
                .await;
            if !cancel_requested {
                let output_file = self.output_path_for(&final_status.task_id);
                let output_preview = read_background_output(&output_file)
                    .await
                    .map(|output| {
                        if output.len() > 500 {
                            format!("{}...", crate::util::truncate_str(&output, 500))
                        } else {
                            output
                        }
                    })
                    .unwrap_or_default();
                Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                    task_id: final_status.task_id.clone(),
                    tool_name: final_status.tool_name.clone(),
                    display_name: final_status.display_name.clone(),
                    session_id: final_status.session_id.clone(),
                    status: final_status.status.clone(),
                    exit_code: final_status.exit_code,
                    output_preview,
                    output_file,
                    duration_secs: final_status.duration_secs.unwrap_or_default(),
                    notify: final_status.notify,
                    wake: final_status.wake,
                }));
            }
            finalized += 1;
        }

        finalized
    }

    /// Clean up old task files (older than specified hours)
    pub async fn cleanup(&self, max_age_hours: u64) -> Result<usize> {
        Ok(self
            .cleanup_filtered(max_age_hours, &std::collections::HashSet::new(), false)
            .await?
            .removed_files)
    }

    /// Clean up old task files, skipping running tasks and optionally filtering by status.
    pub async fn cleanup_filtered(
        &self,
        max_age_hours: u64,
        status_filter: &std::collections::HashSet<&str>,
        dry_run: bool,
    ) -> Result<BackgroundCleanupResult> {
        let mut result = BackgroundCleanupResult {
            matched_files: 0,
            removed_files: 0,
            skipped_running_files: 0,
        };
        let cutoff = cleanup_cutoff(std::time::SystemTime::now(), max_age_hours);

        if let Ok(mut entries) = fs::read_dir(&self.output_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let Ok(metadata) = fs::metadata(&path).await else {
                    continue;
                };
                let Ok(modified) = metadata.modified() else {
                    continue;
                };
                if modified >= cutoff {
                    continue;
                }

                let mut associated_status = None;
                if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
                    associated_status = self.read_status_file(&path).await;
                } else if path.extension().and_then(|ext| ext.to_str()) == Some("output")
                    && let Some(task_id) = path.file_stem().and_then(|stem| stem.to_str())
                {
                    associated_status = self.status(task_id).await;
                }

                if let Some(status) = associated_status.as_ref() {
                    if status.status == BackgroundTaskStatus::Running {
                        result.skipped_running_files += 1;
                        continue;
                    }
                    let status_label = match status.status {
                        BackgroundTaskStatus::Running => "running",
                        BackgroundTaskStatus::Completed => "completed",
                        BackgroundTaskStatus::Superseded => "superseded",
                        BackgroundTaskStatus::Failed => "failed",
                    };
                    if !status_filter.is_empty() && !status_filter.contains(status_label) {
                        continue;
                    }
                } else if !status_filter.is_empty() {
                    continue;
                }

                result.matched_files += 1;
                if !dry_run {
                    let _ = fs::remove_file(&path).await;
                    result.removed_files += 1;
                }
            }
        }

        if dry_run {
            result.removed_files = result.matched_files;
        }

        Ok(result)
    }

    /// Best-effort synchronous snapshot of currently running tasks.
    /// This avoids async calls in render paths.
    pub fn running_snapshot(&self) -> (usize, Vec<String>, Option<RunningBackgroundProgress>) {
        let Ok(tasks) = self.tasks.try_read() else {
            return (0, Vec::new(), None);
        };

        let mut rows: Vec<RunningBackgroundProgress> = Vec::new();
        for task in tasks.values() {
            let status = std::fs::read_to_string(&task.status_path)
                .ok()
                .and_then(|content| serde_json::from_str::<TaskStatusFile>(&content).ok());
            let progress = status.as_ref().and_then(|status| status.progress.clone());
            let label = status
                .as_ref()
                .and_then(|status| status.display_name.clone())
                .or_else(|| task.display_name.clone())
                .unwrap_or_else(|| task.tool_name.clone());

            rows.push(RunningBackgroundProgress {
                task_id: task.task_id.clone(),
                tool_name: task.tool_name.clone(),
                label,
                detail: progress.map(|progress| format_progress_display(&progress, 10)),
            });
        }

        rows.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        let latest = rows.iter().find(|row| row.detail.is_some()).cloned();

        (
            tasks.len(),
            rows.iter().map(|row| row.label.clone()).collect(),
            latest,
        )
    }

    /// Best-effort synchronous lookup of detached tasks that are still running
    /// for a specific session.
    ///
    /// This is primarily used during self-dev reload recovery, where the new
    /// process needs to remind the agent that a previous `bash` command was
    /// persisted into the background instead of being interrupted.
    pub fn persisted_detached_running_tasks_for_session(
        &self,
        session_id: &str,
    ) -> Vec<TaskStatusFile> {
        let mut matches = Vec::new();
        let mut dirs = vec![self.output_dir.clone()];
        if let Some(legacy) = &self.legacy_output_dir {
            dirs.push(legacy.clone());
        }
        for dir in dirs {
            self.collect_persisted_detached(&dir, session_id, &mut matches);
        }
        matches.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        matches.dedup_by(|a, b| a.task_id == b.task_id);
        matches
    }

    fn collect_persisted_detached(
        &self,
        dir: &Path,
        session_id: &str,
        matches: &mut Vec<TaskStatusFile>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }

            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(status) = serde_json::from_str::<TaskStatusFile>(&content) else {
                continue;
            };

            if status.session_id != session_id
                || status.status != BackgroundTaskStatus::Running
                || !status.detached
            {
                continue;
            }

            let Some(pid) = status.pid else {
                continue;
            };

            if crate::platform::is_process_running(pid) {
                matches.push(status);
            }
        }
    }
}

impl Default for BackgroundTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Publish complete JSON using a same-directory replacement. Readers see the
/// old or new document, never an in-place truncated or partially written file.
fn persist_status_bytes(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    // Serialize publication and its terminal-state fence across all managers in
    // this process. Atomic rename alone does not prevent stale Running writes.
    static STATUS_PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _publication = STATUS_PUBLICATION
        .lock()
        .map_err(|_| anyhow::anyhow!("Background status publication lock poisoned"))?;
    let incoming: serde_json::Value = serde_json::from_slice(bytes)?;
    if incoming.get("status").and_then(serde_json::Value::as_str) == Some("running")
        && let Ok(existing) = std::fs::read(path)
        && let Ok(existing) = serde_json::from_slice::<serde_json::Value>(&existing)
        && matches!(
            existing.get("status").and_then(serde_json::Value::as_str),
            Some("completed" | "failed" | "superseded")
        )
    {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Status path has no parent"))?;
    let mut temporary = match tempfile::NamedTempFile::new_in(parent) {
        Ok(temporary) => temporary,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Runtime directories can disappear during cleanup while this
            // manager remains alive. Restore privacy before publishing again;
            // otherwise pruning a finished task loses its only readable state.
            ensure_task_dir(parent);
            tempfile::NamedTempFile::new_in(parent)?
        }
        Err(error) => return Err(error.into()),
    };
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    // Status files carry session ids, command metadata, and error text:
    // keep them owner-only (0600) like the task output files. NamedTempFile
    // already creates 0600 on Unix; assert the mode on the final path so a
    // future temp-file change cannot silently widen it.
    #[cfg(unix)]
    if let Err(error) = crate::alphacode_core::fs::set_permissions_owner_only(path) {
        crate::alphacode_logging::warn(&format!(
            "Failed to restrict background status file {} to owner-only: {}",
            path.display(),
            error
        ));
    }
    Ok(())
}

fn persist_status_sync(path: &std::path::Path, status: &TaskStatusFile) {
    let result = serde_json::to_vec_pretty(status)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| persist_status_bytes(path, &bytes));
    if let Err(error) = result {
        crate::alphacode_logging::warn(&format!(
            "Failed to write status file {}: {}",
            path.display(),
            error
        ));
    }
}

async fn persist_status_async(path: &std::path::Path, status: &TaskStatusFile) {
    let bytes = match serde_json::to_vec_pretty(status) {
        Ok(bytes) => bytes,
        Err(error) => {
            crate::alphacode_logging::warn(&format!(
                "Failed to serialize status file {}: {}",
                path.display(),
                error
            ));
            return;
        }
    };
    let owned_path = path.to_path_buf();
    match tokio::task::spawn_blocking(move || persist_status_bytes(&owned_path, &bytes)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => crate::alphacode_logging::warn(&format!(
            "Failed to write status file {}: {}",
            path.display(),
            error
        )),
        Err(error) => crate::alphacode_logging::warn(&format!(
            "Status writer failed for {}: {}",
            path.display(),
            error
        )),
    }
}

/// Process-wide throttle for opportunistic task-file sweeps.
static LAST_TASK_SWEEP_SECS: AtomicU64 = AtomicU64::new(0);

fn task_sweep_due() -> bool {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    now_secs.saturating_sub(LAST_TASK_SWEEP_SECS.load(Ordering::Relaxed))
        >= TASK_SWEEP_INTERVAL_SECS
}

fn stamp_task_sweep() {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    LAST_TASK_SWEEP_SECS.store(now_secs, Ordering::Relaxed);
}

/// (path, size, modified) for one file in a task directory.
type TaskFileEntry = (PathBuf, u64, std::time::SystemTime);

/// One task's files in a task directory, grouped by task id.
struct TaskFileGroup {
    output: Option<TaskFileEntry>,
    /// Status file entry plus its parsed contents, if readable.
    status: Option<(TaskFileEntry, Option<TaskStatusFile>)>,
}

impl TaskFileGroup {
    fn total_bytes(&self) -> u64 {
        self.output.as_ref().map_or(0, |(_, size, _)| *size)
            + self.status.as_ref().map_or(0, |((_, size, _), _)| *size)
    }

    fn newest_modified(&self) -> std::time::SystemTime {
        let output = self.output.as_ref().map(|(_, _, modified)| *modified);
        let status = self.status.as_ref().map(|((_, _, modified), _)| *modified);
        match (output, status) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => std::time::SystemTime::UNIX_EPOCH,
        }
    }

    /// Whether this group may be removed by the age sweep and/or the
    /// size-budget sweep at `now`.
    ///
    /// Safety rules, in order:
    /// - A `Running` task whose pid or owner process is alive is never
    ///   removed (pid reuse errs toward keeping the files).
    /// - A `Running` task with no pid/owner metadata (legacy files) is
    ///   never removed: there is no way to prove it is not live in
    ///   another process sharing the directory.
    /// - A `Running` task whose recorded process is dead (finished but
    ///   never finalized, or an orphaned phantom) is age-sweep only, so
    ///   size pressure cannot delete an unread result early.
    /// - Terminal tasks are removable by age, and by size once they
    ///   have been settled for a few minutes (not racing a completion
    ///   that is still being published/read).
    /// - An orphan output with no status file (crash between reserve
    ///   and registration) is removable by age, and by size once it is
    ///   an hour old — the foreground phase that precedes registration
    ///   is bounded well below that.
    /// - An unparseable status file is age-sweep only.
    fn sweep_candidacy(&self, now: std::time::SystemTime) -> (bool, bool) {
        let settled = |age: std::time::Duration| {
            now.duration_since(self.newest_modified())
                .map(|elapsed| elapsed >= age)
                .unwrap_or(false)
        };
        match &self.status {
            Some((_, Some(status))) => match status.status {
                BackgroundTaskStatus::Running => {
                    let live = status.pid.is_some_and(crate::platform::is_process_running)
                        || status
                            .owner_pid
                            .is_some_and(crate::platform::is_process_running);
                    if live || (status.pid.is_none() && status.owner_pid.is_none()) {
                        (false, false)
                    } else {
                        (true, false)
                    }
                }
                _ => (true, settled(std::time::Duration::from_secs(300))),
            },
            Some((_, None)) => (true, false),
            None => (true, settled(std::time::Duration::from_secs(3600))),
        }
    }
}

/// Sweep one task directory: remove task file groups older than
/// `retention`, then — if the directory still exceeds
/// `max_total_bytes` — remove the oldest size-eligible groups until it
/// is down to three quarters of the budget. Returns files removed.
///
/// This is the automatic counterpart to manual `bg cleanup`: detached
/// output is capped per file at write time, but without a sweep the
/// number of retained tasks (and total bytes) grew without bound.
/// Work per pass is bounded by [`TASK_SWEEP_SCAN_LIMIT`] /
/// [`TASK_SWEEP_DELETE_LIMIT`]; anything beyond that is handled by a
/// later pass. Concurrent sweepers in other processes are harmless —
/// removal errors are ignored and candidacy never includes live tasks.
fn sweep_task_dir(
    dir: &Path,
    now: std::time::SystemTime,
    retention: std::time::Duration,
    max_total_bytes: u64,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut groups: HashMap<String, TaskFileGroup> = HashMap::new();
    for entry in entries.flatten().take(TASK_SWEEP_SCAN_LIMIT) {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let (task_id, is_output) = if let Some(stem) = file_name.strip_suffix(".output") {
            (stem, true)
        } else if let Some(stem) = file_name.strip_suffix(".status.json") {
            (stem, false)
        } else {
            continue;
        };
        if task_id.is_empty() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let group = groups.entry(task_id.to_string()).or_insert(TaskFileGroup {
            output: None,
            status: None,
        });
        if is_output {
            group.output = Some((path, metadata.len(), modified));
        } else {
            let parsed = std::fs::read_to_string(&path)
                .ok()
                .and_then(|content| serde_json::from_str::<TaskStatusFile>(&content).ok());
            group.status = Some(((path, metadata.len(), modified), parsed));
        }
    }

    let mut total_bytes: u64 = groups.values().map(TaskFileGroup::total_bytes).sum();
    let mut removed_files = 0usize;
    let remove_group = |group: &TaskFileGroup, total_bytes: &mut u64, removed_files: &mut usize| {
        for path in [
            group.output.as_ref().map(|(path, _, _)| path),
            group.status.as_ref().map(|((path, _, _), _)| path),
        ]
        .into_iter()
        .flatten()
        {
            if *removed_files >= TASK_SWEEP_DELETE_LIMIT {
                return;
            }
            if std::fs::remove_file(path).is_ok() {
                *removed_files += 1;
            }
        }
        *total_bytes = total_bytes.saturating_sub(group.total_bytes());
    };

    // Age sweep first: anything past retention that is safe to remove.
    let age_cutoff = now
        .checked_sub(retention)
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let mut size_candidates: Vec<TaskFileGroup> = Vec::new();
    for group in groups.into_values() {
        let (age_eligible, size_eligible) = group.sweep_candidacy(now);
        if age_eligible && group.newest_modified() < age_cutoff {
            remove_group(&group, &mut total_bytes, &mut removed_files);
        } else if size_eligible {
            size_candidates.push(group);
        }
        if removed_files >= TASK_SWEEP_DELETE_LIMIT {
            return removed_files;
        }
    }

    // Size sweep: oldest terminal/orphan groups first, down to 3/4 of
    // the budget so the sweep does not run again on the next task.
    if total_bytes > max_total_bytes {
        size_candidates.sort_by_key(|group| group.newest_modified());
        let target = max_total_bytes / 4 * 3;
        for group in &size_candidates {
            if total_bytes <= target || removed_files >= TASK_SWEEP_DELETE_LIMIT {
                break;
            }
            remove_group(group, &mut total_bytes, &mut removed_files);
        }
    }
    removed_files
}

/// Oldest modification time a cleanup pass may remove: `now` minus
/// `max_age_hours`. The hour count is caller-supplied and unbounded, so
/// the multiplication saturates and an unrepresentable cutoff falls
/// back to the epoch — the safe direction, since a cutoff at the epoch
/// matches no files and an absurd retention request deletes nothing
/// instead of panicking or wrapping into deleting everything.
fn cleanup_cutoff(now: std::time::SystemTime, max_age_hours: u64) -> std::time::SystemTime {
    let max_age = std::time::Duration::from_secs(max_age_hours.saturating_mul(3600));
    now.checked_sub(max_age)
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

/// Catch execution panics without holding a thread-local suppression guard
/// across await points (Tokio may resume the future on another worker thread).
async fn recover_background_execution(
    future: impl std::future::Future<Output = Result<TaskResult>>,
) -> Result<TaskResult> {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|cx| {
        let result = {
            let _guard = crate::alphacode_core::panic_util::suppress_panic_output();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| future.as_mut().poll(cx)))
        };
        match result {
            Ok(poll) => poll,
            Err(payload) => std::task::Poll::Ready(Err(anyhow::anyhow!(
                "Background task panicked: {}",
                crate::alphacode_core::panic_util::panic_payload_to_string(payload.as_ref())
            ))),
        }
    })
    .await
}

/// Global singleton for background task manager
static BACKGROUND_MANAGER: std::sync::OnceLock<BackgroundTaskManager> = std::sync::OnceLock::new();

/// Get the global background task manager
pub fn global() -> &'static BackgroundTaskManager {
    BACKGROUND_MANAGER.get_or_init(BackgroundTaskManager::new)
}

/// Rebuild a progress event from a persisted event record.
///
/// `wait()` normally reports progress straight off the bus, but a missed
/// broadcast falls back to comparing the status file. The record still carries
/// the progress snapshot, so returning `None` there loses information the caller
/// already had. This only reconstructs records that actually describe progress.
fn progress_event_from_record(
    record: Option<&BackgroundTaskEventRecord>,
    status: &TaskStatusFile,
) -> Option<BackgroundTaskProgressEvent> {
    let record = record?;
    if !matches!(
        record.kind,
        BackgroundTaskEventKind::Progress | BackgroundTaskEventKind::Checkpoint
    ) {
        return None;
    }
    Some(BackgroundTaskProgressEvent {
        task_id: status.task_id.clone(),
        tool_name: status.tool_name.clone(),
        display_name: status.display_name.clone(),
        session_id: status.session_id.clone(),
        progress: record.progress.clone()?,
    })
}

/// Preserve the last observed running state when its status file is unavailable.
/// A progress event contains no terminal outcome, exit code, or completion time.
fn running_snapshot_from_progress(event: &BackgroundTaskProgressEvent) -> TaskStatusFile {
    TaskStatusFile {
        task_id: event.task_id.clone(),
        tool_name: event.tool_name.clone(),
        display_name: event.display_name.clone(),
        session_id: event.session_id.clone(),
        status: BackgroundTaskStatus::Running,
        exit_code: None,
        error: None,
        started_at: event.progress.updated_at.clone(),
        completed_at: None,
        duration_secs: None,
        pid: None,
        owner_pid: None,
        owner_instance: None,
        detached: false,
        notify: false,
        wake: false,
        progress: Some(event.progress.clone()),
        event_history: Vec::new(),
    }
}

/// Terminal snapshot rebuilt from a completion event, for a task whose status
/// file is already gone.
///
/// The completion event is the authoritative record of how the task ended
/// (`status`, `exit_code`, `duration_secs`), so unlike the progress
/// variant this one can fill in the real outcome. It deliberately leaves
/// `progress` empty rather than inventing one.
fn terminal_snapshot_from_event(event: &BackgroundTaskCompleted) -> TaskStatusFile {
    let error = match (&event.status, event.exit_code) {
        (BackgroundTaskStatus::Failed, Some(code)) if code != 0 => {
            Some(format!("Command exited with code {code}"))
        }
        _ => None,
    };
    TaskStatusFile {
        task_id: event.task_id.clone(),
        tool_name: event.tool_name.clone(),
        display_name: event.display_name.clone(),
        session_id: event.session_id.clone(),
        status: event.status.clone(),
        exit_code: event.exit_code,
        error,
        started_at: String::new(),
        completed_at: None,
        duration_secs: Some(event.duration_secs),
        pid: None,
        owner_pid: None,
        owner_instance: None,
        detached: false,
        notify: event.notify,
        wake: event.wake,
        progress: None,
        event_history: Vec::new(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod detached_output_sweep_tests {
    use super::*;

    #[test]
    fn generated_task_ids_are_unique_and_carry_pid_and_counter() {
        let ids: std::collections::HashSet<String> = (0..2000)
            .map(|_| BackgroundTaskManager::generate_task_id())
            .collect();
        assert_eq!(ids.len(), 2000);
        let sample = BackgroundTaskManager::generate_task_id();
        let parts: Vec<&str> = sample.split('-').collect();
        assert_eq!(parts.len(), 4, "{sample}");
        // Timestamp first (lexical sort stays chronological), then pid.
        assert!(parts[0].chars().all(|ch| ch.is_ascii_digit()), "{sample}");
        assert_eq!(
            u32::from_str_radix(parts[1], 16).expect("pid hex"),
            std::process::id()
        );
    }

    #[test]
    fn reserved_task_infos_do_not_collide() {
        let dir = tempfile::tempdir().expect("tempdir");
        let manager = BackgroundTaskManager::with_output_dir(dir.path().to_path_buf());
        let first = manager.reserve_task_info();
        std::fs::write(&first.output_file, "first").expect("seed output");
        let second = manager.reserve_task_info();
        assert_ne!(first.task_id, second.task_id);
        assert!(!second.output_file.exists());
        assert!(!second.status_file.exists());
    }

    #[cfg(unix)]
    fn write_task(
        dir: &Path,
        task_id: &str,
        status_json: Option<serde_json::Value>,
        output: &[u8],
    ) {
        std::fs::write(dir.join(format!("{task_id}.output")), output).expect("write output");
        if let Some(status) = status_json {
            std::fs::write(
                dir.join(format!("{task_id}.status.json")),
                serde_json::to_vec(&status).expect("serialize status"),
            )
            .expect("write status");
        }
    }

    #[cfg(unix)]
    fn status_json(task_id: &str, status: &str, pid: Option<u32>) -> serde_json::Value {
        serde_json::json!({
            "task_id": task_id,
            "tool_name": "bash",
            "session_id": "session",
            "status": status,
            "exit_code": null,
            "error": null,
            "started_at": "2026-01-01T00:00:00Z",
            "completed_at": null,
            "duration_secs": null,
            "pid": pid,
            "detached": true,
        })
    }

    #[cfg(unix)]
    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        let secs = when
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_secs() as libc::time_t;
        let times = [
            libc::timespec {
                tv_sec: secs,
                tv_nsec: 0,
            },
            libc::timespec {
                tv_sec: secs,
                tv_nsec: 0,
            },
        ];
        let c_path =
            std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).expect("path without nul");
        let result = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
        assert_eq!(result, 0, "utimensat {}", path.display());
    }

    #[cfg(unix)]
    fn age_all(dir: &Path, when: std::time::SystemTime) {
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            set_mtime(&entry.path(), when);
        }
    }

    #[cfg(unix)]
    #[test]
    fn sweep_removes_old_terminal_and_dead_but_keeps_live_and_legacy_running() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dead_pid = {
            let mut child = std::process::Command::new("true")
                .spawn()
                .expect("spawn true");
            let pid = child.id();
            child.wait().expect("wait true");
            pid
        };
        write_task(
            dir.path(),
            "old-terminal",
            Some(status_json("old-terminal", "completed", None)),
            b"done",
        );
        write_task(
            dir.path(),
            "old-running-live",
            Some(status_json(
                "old-running-live",
                "running",
                Some(std::process::id()),
            )),
            b"live",
        );
        write_task(
            dir.path(),
            "old-running-dead",
            Some(status_json("old-running-dead", "running", Some(dead_pid))),
            b"dead",
        );
        write_task(
            dir.path(),
            "old-running-legacy",
            Some(status_json("old-running-legacy", "running", None)),
            b"legacy",
        );
        write_task(dir.path(), "old-orphan", None, b"orphan");
        let eight_days_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        age_all(dir.path(), eight_days_ago);
        // A recent terminal task must survive the age sweep.
        write_task(
            dir.path(),
            "recent-terminal",
            Some(status_json("recent-terminal", "completed", None)),
            b"recent",
        );

        let removed = sweep_task_dir(
            dir.path(),
            std::time::SystemTime::now(),
            TASK_FILE_RETENTION,
            TASK_DIR_MAX_TOTAL_BYTES,
        );
        assert_eq!(removed, 5, "old terminal/dead/orphan pairs + orphan");
        for gone in ["old-terminal", "old-running-dead", "old-orphan"] {
            assert!(
                !dir.path().join(format!("{gone}.output")).exists(),
                "{gone} output should be swept"
            );
        }
        for kept in ["old-running-live", "old-running-legacy", "recent-terminal"] {
            assert!(
                dir.path().join(format!("{kept}.output")).exists(),
                "{kept} output should be kept"
            );
            assert!(
                dir.path().join(format!("{kept}.status.json")).exists(),
                "{kept} status should be kept"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn sweep_enforces_total_size_budget_oldest_terminal_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Three settled terminal tasks plus one live task, ~630 bytes
        // per group (400 output + status JSON), against a 1800-byte
        // budget (target 1350): the two oldest terminal groups go, the
        // newest terminal and the live task stay.
        for (index, task_id) in ["task-a", "task-b", "task-c"].iter().enumerate() {
            write_task(
                dir.path(),
                task_id,
                Some(status_json(task_id, "completed", None)),
                &[b'x'; 400],
            );
            let when = std::time::SystemTime::now()
                - std::time::Duration::from_secs(3600 - index as u64 * 600);
            set_mtime(&dir.path().join(format!("{task_id}.output")), when);
            set_mtime(&dir.path().join(format!("{task_id}.status.json")), when);
        }
        // A live running task is never size-swept, however large.
        write_task(
            dir.path(),
            "task-live",
            Some(status_json(
                "task-live",
                "running",
                Some(std::process::id()),
            )),
            &[b'y'; 400],
        );

        let removed = sweep_task_dir(
            dir.path(),
            std::time::SystemTime::now(),
            TASK_FILE_RETENTION,
            1800,
        );
        assert_eq!(removed, 4, "two oldest terminal pairs");
        assert!(!dir.path().join("task-a.output").exists());
        assert!(!dir.path().join("task-b.output").exists());
        assert!(dir.path().join("task-c.output").exists());
        assert!(dir.path().join("task-live.output").exists());
    }
}
