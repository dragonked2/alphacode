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
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Instant;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, RwLock, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant as TokioInstant, MissedTickBehavior};

/// Bound how much background task output is loaded into memory at once.
const MAX_BACKGROUND_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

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
    output_dir: PathBuf,
}

impl BackgroundTaskManager {
    /// Create a manager rooted at a specific output directory.
    ///
    /// Primarily for tests; production code should use [`global`].
    pub fn with_output_dir(output_dir: PathBuf) -> Self {
        ensure_task_dir(&output_dir);
        Self {
            tasks: Arc::new(RwLock::new(HashMap::new())),
            output_dir,
        }
    }

    /// Create a new background task manager
    pub fn new() -> Self {
        let output_dir = task_dir();
        Self::with_output_dir(output_dir)
    }

    /// Generate a short, unique task ID
    fn generate_task_id() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        const TASK_ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        // Use last 6 digits of timestamp + 4 random chars
        let rand_part: String = (0..4)
            .map(|_| {
                let idx = (rand::random::<u8>() as usize) % TASK_ID_ALPHABET.len();
                TASK_ID_ALPHABET[idx] as char
            })
            .collect();
        format!(
            "{}{}",
            &timestamp.to_string()[timestamp.to_string().len().saturating_sub(6)..],
            rand_part
        )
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

        let output_path = self.output_path_for(&status.task_id);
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

        let output_path = self.output_path_for(&status.task_id);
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
        let task_id = Self::generate_task_id();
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
        // Reserve registration before publishing status or launching work.
        // Once launched, insertion must not suspend and detach the task if the
        // caller is cancelled while waiting for this registry.
        let mut tasks = self.tasks.write().await;
        let (notify, wake) = normalize_delivery(notify, wake);
        let task_id = Self::generate_task_id();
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
        let mut tasks = self.tasks.write().await;
        let (notify, wake) = normalize_delivery(notify, wake);
        let task_id = Self::generate_task_id();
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

        // Read all status files from disk
        if let Ok(mut entries) = fs::read_dir(&self.output_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false)
                    && let Some(status) = self.read_status_file(&path).await
                {
                    let reconciled = self.finalize_detached_status_if_needed(status, &path).await;
                    let reconciled = self
                        .finalize_orphaned_status_if_needed(reconciled, &path)
                        .await;
                    results.push(reconciled);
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
        read_background_output(&output_path).await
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
                if let Err(error) = crate::platform::signal_detached_process_group(pid, 0)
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
        let Ok(entries) = std::fs::read_dir(&self.output_dir) else {
            return matches;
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

        matches.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        matches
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
