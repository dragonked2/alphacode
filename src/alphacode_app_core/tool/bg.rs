//! Background task management tool
//!
//! Allows the agent to list, wait on, inspect, read output from, and manage
//! background tasks.

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::background;
use crate::alphacode_app_core::bus::BackgroundTaskStatus;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

fn default_watch_notify() -> bool {
    true
}

fn default_watch_wake() -> bool {
    true
}

fn default_wait_return_on_progress() -> bool {
    true
}

/// Default `wait` block. The previous 300s default burned five minutes
/// per wait on silent tasks (a real session lost ~20 minutes to four
/// identical 300s waits on work that never returned), while progress
/// events already return early and completion wake covers long builds
/// without polling. Ninety seconds keeps one wait cheap; callers that
/// know a task is a long build can still ask for up to
/// [`MAX_WAIT_SECONDS`] explicitly. A timeout leaves the task running
/// and preserves its configured completion delivery.
const DEFAULT_WAIT_SECONDS: u64 = 90;
const MAX_WAIT_SECONDS: u64 = 60 * 60;
/// Consecutive timeouts with no progress/output change after which a
/// further identical wait short-circuits as Blocked instead of blocking
/// again. This is a task-level wait cap only: it does not touch any
/// retry/backoff policy inside the task or its tools.
const MAX_IDENTICAL_WAIT_TIMEOUTS: u32 = 2;
const DEFAULT_TAIL_LINES: usize = 80;
const DEFAULT_WAIT_PREVIEW_LINES: usize = 40;
const MAX_OUTPUT_BYTES: usize = 50_000;

pub struct BgTool;

impl BgTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct BgInput {
    /// Action to perform; kill is a compatibility alias for cancel.
    #[serde(default)]
    action: Option<String>,
    /// Short display label describing why this tool call is being made.
    #[serde(default)]
    intent: Option<String>,
    /// Task ID (for single-task actions)
    #[serde(default)]
    task_id: Option<String>,
    /// Task IDs (for multi-task wait/status/output where supported)
    #[serde(default)]
    task_ids: Option<Vec<String>>,
    /// Use the latest matching task when task_id is omitted
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    latest: Option<bool>,
    /// Restrict implicit selection/listing to this session. Defaults to false for list and true for implicit selection.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    session_only: Option<bool>,
    /// Status filter, either a string or array of strings: running/completed/failed/superseded/terminal/all
    #[serde(default)]
    status_filter: Option<Value>,
    /// Max age in hours for cleanup (default: 24)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    max_age_hours: Option<u64>,
    /// Dry-run cleanup without deleting files
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    dry_run: Option<bool>,
    /// Whether to notify on completion when using watch/delivery (default: true)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    notify: Option<bool>,
    /// Whether to wake on completion when using watch/delivery (default: true)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    wake: Option<bool>,
    /// Max seconds to block when using wait (default: 90, capped at 3600)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    max_wait_seconds: Option<u64>,
    /// Whether wait should return on progress/checkpoint events (default: true)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    return_on_progress: Option<bool>,
    /// Multi-task wait mode: any, all, first_failure
    #[serde(default)]
    wait_mode: Option<String>,
    /// Tail only the last N lines for output/tail and wait previews
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    tail_lines: Option<usize>,
    /// Alias for tail_lines
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    lines: Option<usize>,
    /// Include an output preview when wait returns; failed tasks preview by default
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    include_output_preview: Option<bool>,
    /// Optional grace period for detached cancellation before SIGKILL
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    graceful_timeout_ms: Option<u64>,
}

fn infer_action_from_intent(intent: Option<&str>) -> Option<&'static str> {
    let intent = intent?.trim().to_ascii_lowercase();
    if intent.is_empty() {
        return None;
    }

    if intent.contains("wait") || intent.contains("await") {
        Some("wait")
    } else if intent.contains("tail") {
        Some("tail")
    } else if intent.contains("output") || intent.contains("log") {
        Some("output")
    } else if intent.contains("status") || intent.contains("progress") || intent.contains("check") {
        Some("status")
    } else if intent.contains("cancel") || intent.contains("stop") {
        Some("cancel")
    } else if intent.contains("clean") {
        Some("cleanup")
    } else if intent.contains("list") || intent.contains("show") {
        Some("list")
    } else {
        None
    }
}

fn resolve_action(params: &BgInput) -> Result<String> {
    if let Some(action) = params
        .action
        .as_deref()
        .map(str::trim)
        .filter(|action| !action.is_empty())
    {
        let action = action.to_ascii_lowercase();
        return Ok(match action.as_str() {
            "kill" => "cancel".to_string(),
            _ => action,
        });
    }

    if let Some(action) = infer_action_from_intent(params.intent.as_deref()) {
        return Ok(action.to_string());
    }

    Err(anyhow::anyhow!(
        "Missing required bg action. Use one of: list, status, output, tail, cancel (alias: kill), cleanup, delivery, subscribe, wait. For example: bg action=\"wait\"."
    ))
}

fn status_label(status: &BackgroundTaskStatus) -> &'static str {
    match status {
        BackgroundTaskStatus::Running => "running",
        BackgroundTaskStatus::Completed => "completed",
        BackgroundTaskStatus::Superseded => "superseded",
        BackgroundTaskStatus::Failed => "failed",
    }
}

fn is_terminal(status: &BackgroundTaskStatus) -> bool {
    !matches!(status, BackgroundTaskStatus::Running)
}

fn is_success(status: &BackgroundTaskStatus, exit_code: Option<i32>) -> Option<bool> {
    match status {
        BackgroundTaskStatus::Running => None,
        BackgroundTaskStatus::Completed => Some(exit_code.unwrap_or(0) == 0),
        BackgroundTaskStatus::Superseded => Some(true),
        BackgroundTaskStatus::Failed => Some(false),
    }
}

fn parse_status_filter(value: Option<&Value>) -> HashSet<&'static str> {
    let mut set = HashSet::new();
    let Some(value) = value else {
        return set;
    };

    let mut add = |raw: &str| match raw.to_ascii_lowercase().as_str() {
        "running" => {
            set.insert("running");
        }
        "completed" | "success" | "succeeded" => {
            set.insert("completed");
        }
        "failed" | "failure" | "error" => {
            set.insert("failed");
        }
        "superseded" => {
            set.insert("superseded");
        }
        "terminal" | "finished" | "done" => {
            set.insert("completed");
            set.insert("failed");
            set.insert("superseded");
        }
        "all" | "any" => {}
        _ => {}
    };

    match value {
        Value::String(s) => add(s),
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    add(s);
                }
            }
        }
        _ => {}
    }

    set
}

fn task_matches_filter(task: &background::TaskStatusFile, filter: &HashSet<&str>) -> bool {
    filter.is_empty() || filter.contains(status_label(&task.status))
}

fn task_metadata(
    manager: &background::BackgroundTaskManager,
    task: &background::TaskStatusFile,
) -> Value {
    json!({
        "task_id": task.task_id,
        "display_name": task.display_name,
        "tool_name": task.tool_name,
        "status": status_label(&task.status),
        "is_terminal": is_terminal(&task.status),
        "is_success": is_success(&task.status, task.exit_code),
        "exit_code": task.exit_code,
        "error": task.error,
        "session_id": task.session_id,
        "started_at": task.started_at,
        "completed_at": task.completed_at,
        "duration_secs": task.duration_secs,
        "notify": task.notify,
        "wake": task.wake,
        "pid": task.pid,
        "detached": task.detached,
        "progress": task.progress,
        "event_history": task.event_history,
        "output_file": manager.output_path_for(&task.task_id).to_string_lossy(),
        "status_file": manager.status_path_for(&task.task_id).to_string_lossy(),
    })
}

fn format_task_details(task: &background::TaskStatusFile) -> String {
    let mut output = format!(
        "Task: {}\n\
         Name: {}\n\
         Tool: {}\n\
         Status: {}\n\
         Session: {}\n\
         Started: {}\n",
        task.task_id,
        crate::message::background_task_display_label(
            &task.tool_name,
            task.display_name.as_deref()
        ),
        task.tool_name,
        status_label(&task.status),
        task.session_id,
        task.started_at,
    );

    if let Some(completed) = task.completed_at.as_ref() {
        output.push_str(&format!("Completed: {}\n", completed));
    }
    if let Some(duration) = task.duration_secs {
        output.push_str(&format!("Duration: {:.2}s\n", duration));
    }
    if let Some(exit_code) = task.exit_code {
        output.push_str(&format!("Exit code: {}\n", exit_code));
    }
    if let Some(progress) = task.progress.as_ref() {
        output.push_str(&format!(
            "Progress: {}\n",
            crate::background::format_progress_display(progress, 18)
        ));
        output.push_str(&format!("Progress updated: {}\n", progress.updated_at));
    }
    output.push_str(&format!("Notify: {}\n", task.notify));
    output.push_str(&format!("Wake: {}\n", task.wake));
    if let Some(error) = task.error.as_ref() {
        output.push_str(&format!("Error: {}\n", error));
    }

    if !task.event_history.is_empty() {
        output.push_str("Recent events:\n");
        let start = task.event_history.len().saturating_sub(5);
        for event in &task.event_history[start..] {
            let message = event
                .message
                .as_deref()
                .filter(|message| !message.is_empty())
                .map(|message| format!(" · {}", crate::util::truncate_str(message, 80)))
                .unwrap_or_default();
            output.push_str(&format!(
                "- {:?} · {}{}\n",
                event.kind, event.timestamp, message
            ));
        }
    }

    output
}

fn tail_lines(output: &str, lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    let collected: Vec<&str> = output.lines().rev().take(lines).collect();
    collected.into_iter().rev().collect::<Vec<_>>().join("\n")
}

fn output_preview(output: &str, tail: Option<usize>) -> (String, bool) {
    if let Some(lines) = tail {
        let tailed = tail_lines(output, lines);
        let truncated = tailed.len() < output.len();
        return (tailed, truncated);
    }

    if output.len() > MAX_OUTPUT_BYTES {
        (
            format!(
                "{}...\n\n(Output truncated. Use `bg action=\"output\" task_id=... tail_lines=...` to retrieve a portion, or `bg action=\"tail\"` for recent lines.)",
                crate::util::truncate_str(output, MAX_OUTPUT_BYTES)
            ),
            true,
        )
    } else {
        (output.to_string(), false)
    }
}

/// Append a bounded tail preview of `full_output` to a wait report and
/// return its metadata. Shared by the finished, timeout/Blocked, and
/// short-circuited wait returns so partial output is always shown the
/// same way.
fn append_output_preview(output: &mut String, full_output: &str, tail_lines: usize) -> Value {
    let tail = Some(tail_lines);
    let (preview, truncated) = output_preview(full_output, tail);
    if !preview.trim().is_empty() {
        output.push_str("\nOutput preview:\n```text\n");
        output.push_str(&preview);
        if !preview.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("```\n");
    }
    json!({
        "tail_lines": tail,
        "truncated": truncated,
        "output_bytes": full_output.len(),
    })
}

/// Disarm a task's completion wake before a blocking wait, returning the
/// delivery settings to restore if the wait does *not* rendezvous with a
/// terminal result.
///
/// Blocking on `wait` *is* the rendezvous with the result. If the task also
/// carries `wake`, its completion injects a background-task turn while this
/// call is still running, so the agent gets the same result twice and the
/// injected turn races the wait's own return (the regression PR #84
/// reintroduced by removing this disarm). Clearing the flag the moment we
/// are committed to waiting makes the completion publish with `wake=false`;
/// [`restore_wake_after_unfinished_wait`] re-arms it when the wait returns
/// without a terminal result (timeout/progress), so a task that outlives
/// the wait still wakes the session when it eventually completes. The
/// caller can also re-arm explicitly with `action="delivery"`.
async fn disarm_wake_for_blocking_wait(
    manager: &background::BackgroundTaskManager,
    task_id: &str,
) -> Option<(bool, bool)> {
    let prior = manager.status(task_id).await?;
    if prior.wake {
        let _ = manager.update_delivery(task_id, prior.notify, false).await;
    }
    Some((prior.notify, prior.wake))
}

/// Re-arm the wake [`disarm_wake_for_blocking_wait`] cleared, for a task
/// that is still running after the wait returned.
async fn restore_wake_after_unfinished_wait(
    manager: &background::BackgroundTaskManager,
    task_id: &str,
    prior: Option<(bool, bool)>,
) {
    if let Some((notify, wake)) = prior
        && wake
    {
        let _ = manager.update_delivery(task_id, notify, wake).await;
    }
}

fn format_wait_timeout(seconds: u64, task_id: &str, wake: bool) -> String {
    let delivery = if wake {
        "Completion is configured to wake this session."
    } else {
        "Completion will not wake this session. Enable wake with action=\"delivery\" if you need the result without polling."
    };
    format!(
        "Blocked: no terminal event within {seconds}s. Task {task_id} is still running. {delivery} \
         Any success claim requires a terminal result. Do not re-issue an identical wait: \
         do other work, inspect the partial output below, cancel with \
         action=\"cancel\" task_id=\"{task_id}\", or report the task as blocked.\n\n"
    )
}

/// One task's consecutive no-change wait timeouts. `fingerprint` covers
/// the progress/event state and `output_bytes` the output size observed
/// at the last timeout; either changing means the task is making
/// observable progress and the count resets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaitTimeoutState {
    consecutive_timeouts: u32,
    fingerprint: String,
    output_bytes: usize,
}

impl WaitTimeoutState {
    fn record_timeout(&mut self, fingerprint: &str, output_bytes: usize) -> u32 {
        if self.fingerprint == fingerprint && self.output_bytes == output_bytes {
            self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        } else {
            self.consecutive_timeouts = 1;
            self.fingerprint = fingerprint.to_string();
            self.output_bytes = output_bytes;
        }
        self.consecutive_timeouts
    }

    fn blocks_identical_wait(&self, fingerprint: &str, output_bytes: usize) -> bool {
        self.consecutive_timeouts >= MAX_IDENTICAL_WAIT_TIMEOUTS
            && self.fingerprint == fingerprint
            && self.output_bytes == output_bytes
    }
}

fn wait_fingerprint(task: &background::TaskStatusFile) -> String {
    format!(
        "{:?}|{:?}|{}|{:?}",
        task.progress.as_ref().map(|progress| (
            progress.percent.map(f32::to_bits),
            progress.current,
            progress.total,
            progress.message.clone(),
            progress.updated_at.clone(),
        )),
        task.event_history.last().map(|event| (
            format!("{:?}", event.kind),
            event.timestamp.clone(),
            event.message.clone(),
        )),
        task.event_history.len(),
        &task.error,
    )
}

fn wait_timeout_registry()
-> &'static std::sync::Mutex<std::collections::HashMap<String, WaitTimeoutState>> {
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, WaitTimeoutState>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Record a wait timeout for `task_id`; returns the consecutive
/// no-change timeout count. The registry is bounded: past 256 tracked
/// tasks it resets rather than growing for the life of the process.
fn record_wait_timeout(task_id: &str, fingerprint: &str, output_bytes: usize) -> u32 {
    let mut registry = wait_timeout_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if registry.len() >= 256 && !registry.contains_key(task_id) {
        registry.clear();
    }
    registry
        .entry(task_id.to_string())
        .or_insert_with(|| WaitTimeoutState {
            consecutive_timeouts: 0,
            fingerprint: String::new(),
            output_bytes: 0,
        })
        .record_timeout(fingerprint, output_bytes)
}

fn identical_wait_blocked(task_id: &str, fingerprint: &str, output_bytes: usize) -> Option<u32> {
    let registry = wait_timeout_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    registry
        .get(task_id)
        .filter(|state| state.blocks_identical_wait(fingerprint, output_bytes))
        .map(|state| state.consecutive_timeouts)
}

fn clear_wait_timeouts(task_id: &str) {
    wait_timeout_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(task_id);
}

fn wait_reason_label(reason: background::BackgroundTaskWaitReason) -> &'static str {
    match reason {
        background::BackgroundTaskWaitReason::AlreadyFinished => "already_finished",
        background::BackgroundTaskWaitReason::Finished => "finished",
        background::BackgroundTaskWaitReason::Progress => "progress",
        background::BackgroundTaskWaitReason::Checkpoint => "checkpoint",
        background::BackgroundTaskWaitReason::Timeout => "timeout",
    }
}

async fn filtered_tasks(
    manager: &background::BackgroundTaskManager,
    ctx: &ToolContext,
    params: &BgInput,
    default_session_only: bool,
) -> Vec<background::TaskStatusFile> {
    let mut tasks = manager.list().await;
    let session_only = params.session_only.unwrap_or(default_session_only);
    let filter = parse_status_filter(params.status_filter.as_ref());
    tasks.retain(|task| {
        (!session_only || task.session_id == ctx.session_id) && task_matches_filter(task, &filter)
    });
    tasks
}

async fn resolve_task_ids(
    manager: &background::BackgroundTaskManager,
    ctx: &ToolContext,
    params: &BgInput,
    action: &str,
    allow_multiple: bool,
) -> Result<Vec<String>> {
    let task_ids = params.task_ids.as_deref().unwrap_or(&[]);
    if !task_ids.is_empty() {
        if !allow_multiple && task_ids.len() > 1 {
            return Err(anyhow::anyhow!(
                "action '{}' accepts only one task_id; got {} task_ids",
                action,
                task_ids.len()
            ));
        }
        return Ok(task_ids.to_vec());
    }
    if let Some(task_id) = params.task_id.clone() {
        return Ok(vec![task_id]);
    }

    let mut tasks = filtered_tasks(manager, ctx, params, true).await;
    if params.latest.unwrap_or(false) {
        return tasks
            .first()
            .map(|task| vec![task.task_id.clone()])
            .ok_or_else(|| anyhow::anyhow!("No matching background tasks found for latest=true"));
    }

    tasks.retain(|task| task.status == BackgroundTaskStatus::Running);
    match tasks.as_slice() {
        [task] => Ok(vec![task.task_id.clone()]),
        [] => Err(anyhow::anyhow!(
            "task_id is required for {} action unless exactly one matching running task exists in this session. Try `bg action=\"list\" status_filter=\"running\" session_only=true` or pass latest=true.",
            action
        )),
        _ => Err(anyhow::anyhow!(
            "Multiple matching running tasks found; pass task_id, task_ids, or latest=true. Matching task IDs: {}",
            tasks
                .iter()
                .map(|task| task.task_id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

async fn wait_many_polling(
    manager: &background::BackgroundTaskManager,
    task_ids: &[String],
    max_wait: Duration,
    return_on_progress: bool,
    mode: &str,
) -> Result<(String, Vec<background::TaskStatusFile>)> {
    let deadline = Instant::now() + max_wait;
    let mut last_progress = std::collections::HashMap::new();
    for task_id in task_ids {
        if let Some(task) = manager.status(task_id).await {
            last_progress.insert(task_id.clone(), task.progress.clone());
        }
    }

    loop {
        let mut tasks = Vec::new();
        for task_id in task_ids {
            if let Some(task) = manager.status(task_id).await {
                tasks.push(task);
            }
        }

        if mode == "first_failure"
            && tasks
                .iter()
                .any(|task| matches!(task.status, BackgroundTaskStatus::Failed))
        {
            return Ok(("first_failure".to_string(), tasks));
        }
        if mode == "all" && tasks.iter().all(|task| is_terminal(&task.status)) {
            return Ok(("all_finished".to_string(), tasks));
        }
        if mode != "all" && tasks.iter().any(|task| is_terminal(&task.status)) {
            return Ok(("any_finished".to_string(), tasks));
        }
        if return_on_progress {
            for task in &tasks {
                let previous = last_progress.get(&task.task_id).cloned().unwrap_or(None);
                if task.progress != previous {
                    return Ok(("progress".to_string(), tasks));
                }
            }
        }

        if Instant::now() >= deadline {
            return Ok(("timeout".to_string(), tasks));
        }
        for task in &tasks {
            last_progress.insert(task.task_id.clone(), task.progress.clone());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[async_trait]
impl Tool for BgTool {
    fn name(&self) -> &str {
        "bg"
    }

    fn description(&self) -> &str {
        "Manage background tasks. Prefer action='wait' over polling or sleeping. \
         action='output'/'tail' return the output produced so far while a task runs and the full \
         output after it completes. A task adopted from the agent wakes the session when it \
         completes, so after starting long work you can end your turn instead of polling. \
         Call this bg tool directly for status/output; shell `bg` uses job control and does not \
         inspect AlphaCode tasks. Do not guess task output file paths: use the task ID returned \
         when the task starts."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["list", "status", "output", "tail", "cancel", "kill", "cleanup", "watch", "delivery", "subscribe", "wait"],
                    "description": "Prefer wait. kill aliases cancel; watch aliases delivery."
                },
                "task_id": { "type": "string", "description": "Task ID." },
                "task_ids": { "type": "array", "items": {"type":"string"}, "description": "Task IDs for multi-task wait/status." },
                "latest": { "type": "boolean", "description": "Use latest matching task when task_id is omitted." },
                "session_only": { "type": "boolean", "description": "Restrict list/implicit selection to current session." },
                "status_filter": {
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" } }
                    ],
                    "description": "Status filter string or array: running, completed, failed, superseded, terminal, all."
                },
                "max_age_hours": { "type": "integer", "description": "Cleanup age in hours." },
                "dry_run": { "type": "boolean", "description": "For cleanup, report what would be removed without deleting." },
                "notify": { "type": "boolean", "description": "When using delivery/watch/subscribe, whether to notify on completion. Defaults to true." },
                "wake": { "type": "boolean", "description": "When using delivery/watch/subscribe, whether to wake on completion. Defaults to true." },
                "max_wait_seconds": { "type": "integer", "description": "For wait: max seconds to block. Default 90, cap 3600, 0 = immediate check. A timeout returns Blocked with partial output; after 2 identical no-progress timeouts a further identical wait returns Blocked immediately instead of blocking again." },
                "return_on_progress": { "type": "boolean", "description": "For wait: return on the first progress/checkpoint event too. Defaults to true." },
                "wait_mode": { "type": "string", "enum": ["any", "all", "first_failure"], "description": "For multi-task wait, return on any completion, all completions, or first failure. Defaults to any." },
                "tail_lines": { "type": "integer", "description": "Return only the last N output lines for output/tail/wait preview." },
                "lines": { "type": "integer", "description": "Alias for tail_lines." },
                "include_output_preview": { "type": "boolean", "description": "When wait returns, include a recent output preview. Failed tasks include a preview by default." },
                "graceful_timeout_ms": { "type": "integer", "description": "For cancel, grace period for detached process termination before force kill." }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: BgInput = serde_json::from_value(input)?;
        let action = resolve_action(&params)?;
        let manager = background::global();

        match action.as_str() {
            "list" => {
                let tasks = filtered_tasks(manager, &ctx, &params, false).await;
                if tasks.is_empty() {
                    return Ok(ToolOutput::new("No matching background tasks found.")
                        .with_title("bg list"));
                }

                let mut output = String::from("Background Tasks:\n\n");
                output.push_str(&format!(
                    "{:<12} {:<28} {:<10} {:<12} {:<10} {:<28} {}\n",
                    "TASK_ID", "NAME", "TOOL", "STATUS", "DURATION", "PROGRESS", "SESSION"
                ));
                output.push_str(&"-".repeat(121));
                output.push('\n');

                for task in &tasks {
                    let duration = task
                        .duration_secs
                        .map(|d| format!("{:.1}s", d))
                        .unwrap_or_else(|| "running".to_string());
                    let progress = task
                        .progress
                        .as_ref()
                        .map(|progress| crate::background::format_progress_display(progress, 10))
                        .unwrap_or_else(|| "-".to_string());
                    let display_name = crate::message::background_task_display_label(
                        &task.tool_name,
                        task.display_name.as_deref(),
                    );
                    output.push_str(&format!(
                        "{:<12} {:<28} {:<10} {:<12} {:<10} {:<28} {}\n",
                        task.task_id,
                        crate::util::truncate_str(&display_name, 28),
                        task.tool_name,
                        status_label(&task.status),
                        duration,
                        crate::util::truncate_str(&progress, 28),
                        &task.session_id[..8.min(task.session_id.len())]
                    ));
                }

                Ok(ToolOutput::new(output).with_title("bg list").with_metadata(json!({
                    "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                    "count": tasks.len(),
                })))
            }

            "status" => {
                let task_ids = resolve_task_ids(manager, &ctx, &params, "status", true).await?;
                let mut tasks = Vec::new();
                let mut output = String::new();
                for task_id in task_ids {
                    let task = manager
                        .status(&task_id)
                        .await
                        .ok_or_else(|| anyhow::anyhow!("Task not found: {}", task_id))?;
                    if !output.is_empty() {
                        output.push_str("\n---\n");
                    }
                    output.push_str(&format_task_details(&task));
                    if matches!(task.status, BackgroundTaskStatus::Failed) {
                        crate::logging::warn(&format!(
                            "[tool:bg] task {} ({}) failed in session {} exit_code={:?} error={}",
                            task.task_id,
                            task.tool_name,
                            task.session_id,
                            task.exit_code,
                            task.error.as_deref().unwrap_or("<none>")
                        ));
                    }
                    tasks.push(task);
                }
                Ok(ToolOutput::new(output).with_title("bg status").with_metadata(json!({
                    "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                    "task": tasks.first().map(|task| task_metadata(manager, task)),
                })))
            }

            "output" | "tail" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "output", false)
                    .await?
                    .remove(0);
                let tail = if action == "tail" {
                    Some(
                        params
                            .tail_lines
                            .or(params.lines)
                            .unwrap_or(DEFAULT_TAIL_LINES),
                    )
                } else {
                    params.tail_lines.or(params.lines)
                };
                let output = match manager.output(&task_id).await {
                    Some(text) => text,
                    None => {
                        // No output is available. Distinguish the
                        // common cases so the agent can recover without
                        // blocking on the user:
                        //   - Task is still running in this process: its
                        //     live mirror is empty, i.e. it has produced
                        //     no output yet; tell the model to wait.
                        //   - Task status is known (started/finished) but the
                        //     on-disk file was cleaned up: tell the model
                        //     what the task's final status was, so it can
                        //     decide whether to inspect status.json or move
                        //     on.
                        //   - Task is genuinely unknown: surface the original
                        //     "task may not exist" message.
                        if manager.is_live_task_confirmed(&task_id).await {
                            return Err(anyhow::anyhow!(
                                "Task {task_id} is still running and has produced \
                                 no output yet. Output appears here as the task \
                                 produces it; use `bg action=wait \
                                 task_id={task_id}` to block on completion or the \
                                 next progress event instead of re-checking."
                            ));
                        }
                        match manager.status(&task_id).await {
                            Some(status) => {
                                return Err(anyhow::anyhow!(
                                    "Output for task {task_id} is not on disk (final \
                                     status: {:?}, exit: {:?}). The output file was \
                                     probably cleaned up after the task finished. \
                                     Read the status with \
                                     `bg action=status task_id={task_id}` for the \
                                     final report, or start a new task.",
                                    status.status,
                                    status.exit_code,
                                ));
                            }
                            None => {
                                return Err(anyhow::anyhow!(
                                    "Output not found for task: {task_id}. Task may \
                                     not exist or output file was deleted. Use \
                                     `bg action=list` to see what tasks this \
                                     session has."
                                ));
                            }
                        }
                    }
                };
                let (rendered, truncated) = output_preview(&output, tail);
                let status = manager.status(&task_id).await;
                Ok(ToolOutput::new(rendered)
                    .with_title(format!("bg {} {}", action, task_id))
                    .with_metadata(json!({
                        "task_id": task_id,
                        "task": status.as_ref().map(|task| task_metadata(manager, task)),
                        "tail_lines": tail,
                        "truncated": truncated,
                        "output_bytes": output.len(),
                    })))
            }

            "cancel" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "cancel", false)
                    .await?
                    .remove(0);
                let grace = Duration::from_millis(params.graceful_timeout_ms.unwrap_or(400));
                match manager.cancel_with_grace(&task_id, grace).await? {
                    true => Ok(ToolOutput::new(format!("Task {} cancelled.", task_id))
                        .with_title(format!("bg cancel {}", task_id))
                        .with_metadata(json!({"task_id": task_id, "cancelled": true, "graceful_timeout_ms": grace.as_millis()}))),
                    false => match manager.status(&task_id).await {
                        Some(task) => Ok(ToolOutput::new(format!(
                            "Task {} was already finished (status: {}). Nothing to cancel.",
                            task_id,
                            status_label(&task.status)
                        ))
                        .with_title(format!("bg cancel {}", task_id))
                        .with_metadata(json!({
                            "task_id": task_id,
                            "cancelled": false,
                            "already_finished": true,
                            "status": status_label(&task.status),
                            "graceful_timeout_ms": grace.as_millis(),
                        }))),
                        None => Err(anyhow::anyhow!(
                            "Task {} not found. Use `bg action=list` to inspect tasks in this session.",
                            task_id
                        )),
                    },
                }
            }

            "cleanup" => {
                let max_age = params.max_age_hours.unwrap_or(24);
                let filter = parse_status_filter(params.status_filter.as_ref());
                let dry_run = params.dry_run.unwrap_or(false);
                let result = manager.cleanup_filtered(max_age, &filter, dry_run).await?;
                Ok(ToolOutput::new(format!(
                    "{} {} old task files (older than {} hours). Skipped {} running task file(s).",
                    if dry_run { "Would remove" } else { "Removed" },
                    result.removed_files,
                    max_age,
                    result.skipped_running_files
                ))
                .with_title("bg cleanup")
                .with_metadata(json!({
                    "removed_files": result.removed_files,
                    "matched_files": result.matched_files,
                    "skipped_running_files": result.skipped_running_files,
                    "dry_run": dry_run,
                    "max_age_hours": max_age,
                })))
            }

            "watch" | "delivery" | "subscribe" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "delivery", false)
                    .await?
                    .remove(0);
                let notify = params.notify.unwrap_or_else(default_watch_notify);
                let wake = params.wake.unwrap_or_else(default_watch_wake);
                match manager.update_delivery(&task_id, notify, wake).await? {
                    Some(task) => Ok(ToolOutput::new(format!(
                        "Updated background task delivery for {}.\nStatus: {}\nNotify: {}\nWake: {}",
                        task_id,
                        status_label(&task.status),
                        task.notify,
                        task.wake
                    ))
                    .with_title(format!("bg delivery {}", task_id))
                    .with_metadata(json!({
                        "task_id": task.task_id,
                        "task": task_metadata(manager, &task),
                        "status": status_label(&task.status),
                        "notify": task.notify,
                        "wake": task.wake,
                    }))),
                    None => Err(anyhow::anyhow!("Task not found: {}", task_id)),
                }
            }

            "wait" => {
                let task_ids = resolve_task_ids(manager, &ctx, &params, "wait", true).await?;
                let requested_wait = params.max_wait_seconds.unwrap_or(DEFAULT_WAIT_SECONDS);
                let capped_wait = requested_wait.min(MAX_WAIT_SECONDS);
                let wait_duration = Duration::from_secs(capped_wait);

                if task_ids.len() > 1 {
                    // See `disarm_wake_for_blocking_wait`: a blocking wait is
                    // the rendezvous, so no waited-on task may also wake the
                    // session for the same completion.
                    let mut prior_delivery = Vec::with_capacity(task_ids.len());
                    for id in &task_ids {
                        let prior = disarm_wake_for_blocking_wait(manager, id).await;
                        prior_delivery.push((id.clone(), prior));
                    }
                    let mode = params.wait_mode.as_deref().unwrap_or("any");
                    let mode = if matches!(mode, "all" | "first_failure") {
                        mode
                    } else {
                        "any"
                    };
                    // Stop after MAX_IDENTICAL_WAIT_TIMEOUTS no-change
                    // timeouts: if every waited-on task is already in
                    // that state, return Blocked immediately instead of
                    // burning another identical wait.
                    let mut pre_tasks = Vec::new();
                    let mut all_blocked = capped_wait > 0;
                    for id in &task_ids {
                        match manager.status(id).await {
                            Some(task) if !is_terminal(&task.status) => {
                                let output_bytes =
                                    manager.output(id).await.map(|text| text.len()).unwrap_or(0);
                                if identical_wait_blocked(
                                    id,
                                    &wait_fingerprint(&task),
                                    output_bytes,
                                )
                                .is_none()
                                {
                                    all_blocked = false;
                                }
                                pre_tasks.push(task);
                            }
                            Some(task) => {
                                all_blocked = false;
                                pre_tasks.push(task);
                            }
                            None => {
                                all_blocked = false;
                            }
                        }
                    }
                    let wait_started = Instant::now();
                    let (reason, mut tasks) = if all_blocked && pre_tasks.len() == task_ids.len() {
                        ("blocked".to_string(), pre_tasks)
                    } else {
                        wait_many_polling(
                            manager,
                            &task_ids,
                            wait_duration,
                            params
                                .return_on_progress
                                .unwrap_or_else(default_wait_return_on_progress),
                            mode,
                        )
                        .await?
                    };
                    let elapsed_wait_secs = wait_started.elapsed().as_secs_f64();
                    // Tasks this wait did not rendezvous with are still
                    // running: give them their wake back.
                    for (id, prior) in &prior_delivery {
                        let still_running = tasks
                            .iter()
                            .find(|task| &task.task_id == id)
                            .is_none_or(|task| !is_terminal(&task.status));
                        if still_running {
                            restore_wake_after_unfinished_wait(manager, id, *prior).await;
                            if let Some((_, prior_wake)) = prior
                                && let Some(task) =
                                    tasks.iter_mut().find(|task| &task.task_id == id)
                            {
                                task.wake = *prior_wake;
                            }
                        }
                    }
                    let mut consecutive_timeouts = serde_json::Map::new();
                    let mut output = if reason == "timeout" || reason == "blocked" {
                        format!(
                            "Blocked: multi-task wait returned: {reason} after {elapsed_wait_secs:.1}s. \
                             Do not re-issue an identical wait: do other work, cancel a task, \
                             or report it as blocked.\nMode: {mode}\n\n"
                        )
                    } else {
                        format!("Multi-task wait returned: {reason}\nMode: {mode}\n\n")
                    };
                    for task in &tasks {
                        output.push_str(&format!(
                            "- {} · {} · {}\n",
                            task.task_id,
                            crate::message::background_task_display_label(
                                &task.tool_name,
                                task.display_name.as_deref()
                            ),
                            status_label(&task.status)
                        ));
                        if is_terminal(&task.status) {
                            clear_wait_timeouts(&task.task_id);
                        } else if reason == "timeout" && capped_wait > 0 {
                            let full_output = manager.output(&task.task_id).await;
                            let count = record_wait_timeout(
                                &task.task_id,
                                &wait_fingerprint(task),
                                full_output.as_deref().map(str::len).unwrap_or(0),
                            );
                            consecutive_timeouts.insert(task.task_id.clone(), json!(count));
                            if let Some(full_output) = full_output.as_deref() {
                                append_output_preview(
                                    &mut output,
                                    full_output,
                                    params
                                        .tail_lines
                                        .or(params.lines)
                                        .unwrap_or(DEFAULT_WAIT_PREVIEW_LINES),
                                );
                            }
                        }
                    }
                    return Ok(ToolOutput::new(output).with_title("bg wait multiple").with_metadata(json!({
                        "wait_reason": reason,
                        "wait_mode": mode,
                        "timed_out": reason == "timeout",
                        "blocked": reason == "timeout" || reason == "blocked",
                        "consecutive_timeouts": consecutive_timeouts,
                        "elapsed_wait_secs": elapsed_wait_secs,
                        "max_wait_seconds": capped_wait,
                        "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                    })));
                }

                let Some(task_id) = task_ids.into_iter().next() else {
                    return Err(anyhow::anyhow!(
                        "Missing task_id; provide a task_id or use latest=true"
                    ));
                };
                // Stop after MAX_IDENTICAL_WAIT_TIMEOUTS no-change
                // timeouts: a further identical wait returns Blocked
                // immediately (task id, count, partial output) instead
                // of burning another full wait on a silent task. Any
                // progress/output change since the last timeout clears
                // the guard, as does an explicit 0s status check.
                if capped_wait > 0
                    && let Some(task) = manager.status(&task_id).await
                    && !is_terminal(&task.status)
                {
                    let full_output = manager.output(&task_id).await;
                    let output_bytes = full_output.as_deref().map(str::len).unwrap_or(0);
                    if let Some(count) =
                        identical_wait_blocked(&task_id, &wait_fingerprint(&task), output_bytes)
                    {
                        let mut output = format!(
                            "Blocked: task {task_id} already timed out {count} times with no \
                             progress or output change, so this identical wait was not run. \
                             Do other work, cancel with action=\"cancel\" task_id=\"{task_id}\", \
                             or report the task as blocked.\n\n"
                        );
                        output.push_str(&format_task_details(&task));
                        let mut preview_meta = Value::Null;
                        if let Some(full_output) = full_output.as_deref() {
                            preview_meta = append_output_preview(
                                &mut output,
                                full_output,
                                params
                                    .tail_lines
                                    .or(params.lines)
                                    .unwrap_or(DEFAULT_WAIT_PREVIEW_LINES),
                            );
                        }
                        return Ok(ToolOutput::new(output)
                            .with_title(format!("bg wait {task_id}"))
                            .with_metadata(json!({
                                "task_id": task.task_id,
                                "task": task_metadata(manager, &task),
                                "display_name": task.display_name,
                                "status": status_label(&task.status),
                                "wait_reason": "blocked",
                                "timed_out": false,
                                "blocked": true,
                                "consecutive_timeouts": count,
                                "elapsed_wait_secs": 0.0,
                                "max_wait_seconds": capped_wait,
                                "exit_code": task.exit_code,
                                "progress": task.progress,
                                "output_preview": preview_meta,
                            })));
                    }
                }
                // See `disarm_wake_for_blocking_wait`: blocking here is the
                // rendezvous, so the completion must not also wake the agent.
                let prior_delivery = disarm_wake_for_blocking_wait(manager, &task_id).await;
                let wait_started = Instant::now();
                match manager
                    .wait(
                        &task_id,
                        wait_duration,
                        params
                            .return_on_progress
                            .unwrap_or_else(default_wait_return_on_progress),
                    )
                    .await
                {
                    Some(wait_result) => {
                        let task = wait_result.task;
                        let reason = wait_result.reason;
                        // A wait that returns without a terminal result
                        // (timeout/progress/checkpoint) did not rendezvous:
                        // restore the wake so the eventual completion still
                        // wakes the session, and report the restored setting.
                        let mut task = task;
                        if !is_terminal(&task.status) {
                            restore_wake_after_unfinished_wait(manager, &task_id, prior_delivery)
                                .await;
                            if let Some((_, prior_wake)) = prior_delivery {
                                task.wake = prior_wake;
                            }
                        }
                        let reason_str = wait_reason_label(reason);
                        let mut output = match reason {
                            background::BackgroundTaskWaitReason::AlreadyFinished => {
                                "Background task was already finished.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Finished => {
                                "Background task finished.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Progress => {
                                "Background task emitted a progress event.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Checkpoint => {
                                "Background task emitted a checkpoint event.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Timeout => {
                                format_wait_timeout(capped_wait, &task_id, task.wake)
                            }
                        };
                        output.push_str(&format_task_details(&task));
                        if requested_wait > MAX_WAIT_SECONDS {
                            output.push_str(&format!(
                                "Requested wait was capped from {}s to {}s.\n",
                                requested_wait, MAX_WAIT_SECONDS
                            ));
                        }

                        let elapsed_wait_secs = wait_started.elapsed().as_secs_f64();
                        let timed_out =
                            matches!(reason, background::BackgroundTaskWaitReason::Timeout);
                        // A timeout returns Blocked with partial output by
                        // default, so the caller can judge the task
                        // instead of waiting again blind.
                        let include_preview = params.include_output_preview.unwrap_or({
                            matches!(task.status, BackgroundTaskStatus::Failed)
                                || matches!(
                                    reason,
                                    background::BackgroundTaskWaitReason::Finished
                                        | background::BackgroundTaskWaitReason::Timeout
                                )
                        });
                        let full_output = if include_preview || timed_out {
                            manager.output(&task.task_id).await
                        } else {
                            None
                        };
                        let consecutive_timeouts = if timed_out && capped_wait > 0 {
                            let count = record_wait_timeout(
                                &task.task_id,
                                &wait_fingerprint(&task),
                                full_output.as_deref().map(str::len).unwrap_or(0),
                            );
                            output.push_str(&format!(
                                "Waited {elapsed_wait_secs:.1}s; consecutive no-progress \
                                 wait timeouts for this task: {count}.\n"
                            ));
                            count
                        } else if timed_out {
                            // A 0s immediate check burned no wait time;
                            // it neither counts toward nor resets the
                            // identical-wait guard.
                            0
                        } else {
                            // Terminal/progress/checkpoint returns prove
                            // the task moved; reset the identical-wait
                            // guard.
                            clear_wait_timeouts(&task.task_id);
                            0
                        };
                        let mut preview_meta = Value::Null;
                        if include_preview && let Some(full_output) = full_output.as_deref() {
                            preview_meta = append_output_preview(
                                &mut output,
                                full_output,
                                params
                                    .tail_lines
                                    .or(params.lines)
                                    .unwrap_or(DEFAULT_WAIT_PREVIEW_LINES),
                            );
                        }

                        Ok(ToolOutput::new(output)
                            .with_title(format!("bg wait {}", task_id))
                            .with_metadata(json!({
                                "task_id": task.task_id,
                                "task": task_metadata(manager, &task),
                                "display_name": task.display_name,
                                "status": status_label(&task.status),
                                "wait_reason": reason_str,
                                "timed_out": timed_out,
                                "blocked": timed_out,
                                "consecutive_timeouts": consecutive_timeouts,
                                "elapsed_wait_secs": elapsed_wait_secs,
                                "max_wait_seconds": capped_wait,
                                "return_on_progress": params.return_on_progress.unwrap_or_else(default_wait_return_on_progress),
                                "exit_code": task.exit_code,
                                "progress": task.progress,
                                "progress_event": wait_result.progress_event,
                                "event_record": wait_result.event_record,
                                "output_preview": preview_meta,
                            })))
                    }
                    None => Err(anyhow::anyhow!("Task not found: {}", task_id)),
                }
            }

            _ => Err(anyhow::anyhow!(
                "Unknown action: {}. Valid actions: list, status, output, tail, cancel (alias: kill), cleanup, watch, delivery, subscribe, wait. Example: {{\"action\": \"wait\", \"task_id\": \"...\"}}",
                action
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Result, anyhow};

    #[tokio::test]
    async fn wait_timeout_preserves_completion_wake_and_reports_the_setting() -> Result<()> {
        let manager = background::global();
        let session_id = "test-bg-wait-delivery";
        let tool = BgTool::new();
        for wake in [true, false] {
            let (release, blocked) = tokio::sync::oneshot::channel();
            let task = manager
                .spawn_with_notify("bash", None, session_id, true, wake, |_| async move {
                    blocked.await?;
                    Ok(background::TaskResult::completed(Some(0)))
                })
                .await;
            let context = ToolContext {
                session_id: session_id.to_string(),
                message_id: "test".into(),
                tool_call_id: "wait".into(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: crate::alphacode_tool_core::ToolExecutionMode::AgentTurn,
            };
            let output = tool
                .execute(
                    json!({
                        "action": "wait",
                        "task_id": task.task_id,
                        "max_wait_seconds": 0,
                        "return_on_progress": false,
                    }),
                    context,
                )
                .await?;
            let running = manager.status(&task.task_id).await.unwrap();
            release.send(()).unwrap();
            let finished = manager
                .wait(&task.task_id, Duration::from_secs(5), false)
                .await
                .unwrap();

            assert_eq!(running.status, BackgroundTaskStatus::Running);
            assert_eq!(running.wake, wake);
            assert_eq!(finished.task.status, BackgroundTaskStatus::Completed);
            assert_eq!(finished.task.wake, wake);
            let expected = if wake {
                "configured to wake this session"
            } else {
                "will not wake this session"
            };
            assert!(output.output.contains(expected));
        }
        Ok(())
    }

    #[tokio::test]
    async fn blocking_wait_that_rendezvous_disarms_completion_wake() -> Result<()> {
        // Regression for the PR #84 removal: a wait that blocks until the
        // task finishes is the rendezvous, so the completion must not also
        // wake the session (double report). The wake flag the completion
        // publishes is read from the delivery flags at finalize time, which
        // the wait's pre-disarm controls.
        let manager = background::global();
        let session_id = "test-bg-wait-disarm";
        let tool = BgTool::new();
        let (release, blocked) = tokio::sync::oneshot::channel::<()>();
        let task = manager
            .spawn_with_notify("bash", None, session_id, true, true, |_| async move {
                blocked.await?;
                Ok(background::TaskResult::completed(Some(0)))
            })
            .await;
        let context = ToolContext {
            session_id: session_id.to_string(),
            message_id: "test".into(),
            tool_call_id: "wait".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::alphacode_tool_core::ToolExecutionMode::AgentTurn,
        };
        let task_id = task.task_id.clone();
        let wait = tokio::spawn(async move {
            tool.execute(
                json!({
                    "action": "wait",
                    "task_id": task_id,
                    "max_wait_seconds": 10,
                    "return_on_progress": false,
                }),
                context,
            )
            .await
        });
        // Wait until the waiter has actually entered `manager.wait`
        // before releasing the task. Polling `wake=false` was not a
        // rendezvous: the disarm happens *before* `wait` is entered, so
        // the task could complete in between and the wait then reported
        // `already_finished` instead of `finished` — the flake this
        // replaces. A registered waiter has subscribed to the bus and
        // observed the task running, so a completion after registration
        // deterministically rendezvouses as `finished`; registration also
        // implies the disarm already happened in the same call.
        let mut entered = false;
        for _ in 0..200 {
            if manager.waiter_count(&task.task_id) > 0 {
                entered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            entered,
            "the blocking wait must register as a waiter before it returns"
        );
        let disarmed = manager.status(&task.task_id).await.unwrap();
        assert!(
            !disarmed.wake,
            "the blocking wait must disarm the completion wake before it returns"
        );
        release.send(()).unwrap();
        let output = wait.await??;
        assert_eq!(
            output.metadata.as_ref().map(|meta| &meta["wait_reason"]),
            Some(&json!("finished"))
        );
        let finished = manager.status(&task.task_id).await.unwrap();
        assert_eq!(finished.status, BackgroundTaskStatus::Completed);
        assert!(
            !finished.wake,
            "a rendezvoused completion must not also wake the session"
        );
        Ok(())
    }

    #[test]
    fn kill_is_advertised_and_resolves_to_the_existing_cancel_action() -> Result<()> {
        let schema = BgTool::new().parameters_schema();
        assert!(
            schema["properties"]["action"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("kill"))
        );
        for action in ["kill", " KILL ", "cancel"] {
            let params: BgInput =
                serde_json::from_value(json!({"action": action, "task_id": "task-123"}))?;
            assert_eq!(resolve_action(&params)?, "cancel");
            assert_eq!(params.task_id.as_deref(), Some("task-123"));
        }
        let params: BgInput = serde_json::from_value(json!({"action": "pkill"}))?;
        assert_eq!(
            resolve_action(&params)?,
            "pkill",
            "only the explicit compatibility alias is accepted"
        );
        Ok(())
    }

    #[test]
    fn status_filter_schema_any_of_branches_have_types() -> Result<()> {
        let schema = BgTool::new().parameters_schema();
        let branches = schema["properties"]["status_filter"]["anyOf"]
            .as_array()
            .ok_or_else(|| anyhow!("status_filter should define anyOf branches"))?;

        assert_eq!(branches[0]["type"], json!("string"));
        assert_eq!(branches[1]["type"], json!("array"));
        assert_eq!(branches[1]["items"]["type"], json!("string"));
        Ok(())
    }

    #[test]
    fn resolve_action_infers_wait_from_intent_only_call() -> Result<()> {
        let params: BgInput = serde_json::from_value(json!({
            "intent": "Wait for library tests",
            "latest": true
        }))?;

        assert_eq!(resolve_action(&params)?, "wait");
        Ok(())
    }

    #[test]
    fn resolve_action_reports_clear_error_when_missing_and_not_inferable() -> Result<()> {
        let params: BgInput = serde_json::from_value(json!({
            "intent": "Background task",
        }))?;

        let err = resolve_action(&params).expect_err("action should be required");
        assert!(
            err.to_string().contains("Missing required bg action"),
            "err={err:?}"
        );
        Ok(())
    }

    #[test]
    fn default_wait_cap_is_well_under_the_old_300_seconds() {
        assert_eq!(DEFAULT_WAIT_SECONDS, 90);
        const { assert!(DEFAULT_WAIT_SECONDS < 300) };
        // Explicit long waits remain available for known long builds.
        assert_eq!(MAX_WAIT_SECONDS, 3600);
        let schema = BgTool::new().parameters_schema();
        let description = schema["properties"]["max_wait_seconds"]["description"]
            .as_str()
            .unwrap();
        assert!(description.contains("Default 90"), "{description}");
        assert!(description.contains("Blocked"), "{description}");
    }

    #[test]
    fn identical_timeouts_block_after_the_cap_and_reset_on_change() {
        let mut state = WaitTimeoutState {
            consecutive_timeouts: 0,
            fingerprint: String::new(),
            output_bytes: 0,
        };
        assert_eq!(state.record_timeout("silent", 0), 1);
        assert!(!state.blocks_identical_wait("silent", 0));
        assert_eq!(state.record_timeout("silent", 0), 2);
        assert!(state.blocks_identical_wait("silent", 0));
        // Output growth or a progress change means the task moved:
        // the next wait is allowed and the count restarts.
        assert!(!state.blocks_identical_wait("silent", 128));
        assert!(!state.blocks_identical_wait("progressed", 0));
        assert_eq!(state.record_timeout("silent", 128), 1);
        assert_eq!(state.record_timeout("progressed", 128), 1);
        assert!(!state.blocks_identical_wait("progressed", 128));
    }

    #[test]
    fn wait_timeout_report_is_blocked_with_cancel_or_report_guidance() {
        let report = format_wait_timeout(90, "task-123", false);
        assert!(report.starts_with("Blocked:"), "{report}");
        assert!(report.contains("task-123"), "{report}");
        assert!(report.contains("90s"), "{report}");
        assert!(report.contains("action=\"cancel\""), "{report}");
        assert!(report.contains("report the task as blocked"), "{report}");
        assert!(!report.contains("wait again"), "{report}");
    }
}
