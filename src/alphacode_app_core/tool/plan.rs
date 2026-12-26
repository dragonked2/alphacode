use crate::alphacode_tool_core::{Tool, ToolContext};
use crate::alphacode_tool_types::ToolOutput;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// Plan steps live in the same durable per-session todo store the
/// `todo` tool and the compaction working-state pin read, tagged with
/// this group. One store, three surfaces: a plan set here is the plan
/// the pin resurrects after compaction, not a second list to drift.
const PLAN_GROUP: &str = "plan";
const MAX_PLAN_STEPS: usize = 100;
const MAX_PLAN_STEP_CHARS: usize = 500;
const PLAN_STATUSES: [&str; 5] = [
    "pending",
    "in_progress",
    "completed",
    "blocked",
    "cancelled",
];

const MAX_PLAN_FILE_PREVIEW_BYTES: usize = 8_000;
const MAX_PLAN_DIRECTORY_ENTRIES: usize = 500;

/// Plan tool: a real structured plan plus read-only exploration.
///
/// `set_steps` / `show` / `update_step` maintain the session's plan —
/// ordered steps with status, priority and dependencies — in the same
/// durable todo store the `todo` tool and compaction pin read, so the
/// plan survives compaction and restart and is surfaced identically
/// everywhere. The exploration actions (`read_file`, `list_dir`,
/// `search`, `analyze`) remain strictly read-only: this tool never
/// modifies workspace files, only plan state.
pub struct PlanModeTool;

#[async_trait]
impl Tool for PlanModeTool {
    fn name(&self) -> &str {
        "plan"
    }

    fn description(&self) -> &str {
        "Structured plan plus read-only exploration. set_steps records the ordered plan (steps with id/content/status/priority/blocked_by) in durable session state shared with the todo tool and compaction; show renders steps, counts and the next step; update_step moves one step's status (completed requires completion_confidence 0-100, evidence-backed). read_file/list_dir/search/analyze explore without modifying workspace files. Set the plan before multi-step work and update it as steps complete."
    }

    fn execution_class(&self, input: &Value) -> crate::alphacode_tool_core::ToolExecutionClass {
        match input.get("action").and_then(Value::as_str) {
            Some("set_steps" | "update_step") => {
                crate::alphacode_tool_core::ToolExecutionClass::Mutating
            }
            _ => crate::alphacode_tool_core::ToolExecutionClass::ReadOnly,
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["set_steps", "show", "update_step", "read_file", "list_dir", "search", "analyze", "summary"],
                    "description": "set_steps/show/update_step maintain the structured plan; the rest are read-only exploration."
                },
                "steps": {
                    "type": "array",
                    "description": "set_steps: the full ordered plan (replaces prior plan steps; other todos are preserved).",
                    "items": {
                        "type": "object",
                        "required": ["content"],
                        "properties": {
                            "id": {"type": "string", "description": "Stable step id (default step-N)."},
                            "content": {"type": "string"},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "blocked", "cancelled"]},
                            "priority": {"type": "string", "enum": ["high", "medium", "low"]},
                            "blocked_by": {"type": "array", "items": {"type": "string"}},
                            "completion_confidence": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Required for a completed step: evidence-backed 0-100."}
                        }
                    }
                },
                "step_id": {"type": "string", "description": "update_step: id of the step to move."},
                "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "blocked", "cancelled"], "description": "update_step: new status."},
                "completion_confidence": {"type": "integer", "minimum": 0, "maximum": 100, "description": "update_step: required when status is completed."},
                "path": {
                    "type": "string",
                    "description": "File or directory path to read/analyze."
                },
                "pattern": {
                    "type": "string",
                    "description": "Search pattern (for 'search' action)."
                },
                "query": {
                    "type": "string",
                    "description": "Analysis query (for 'analyze' action)."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let action = input
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("summary");

        let workdir_path = ctx.resolve_path_guarded(Path::new("."))?;
        let workdir = workdir_path.to_string_lossy().into_owned();

        match action {
            "set_steps" => set_plan_steps(&input, &ctx),
            "show" => show_plan(&ctx),
            "update_step" => update_plan_step(&input, &ctx),
            "read_file" => {
                let path = input.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let full_path = ctx.resolve_path_guarded(Path::new(path))?;

                let read_preview = async {
                    use tokio::io::AsyncReadExt as _;

                    let metadata = tokio::fs::metadata(&full_path).await?;
                    let file = tokio::fs::File::open(&full_path).await?;
                    let mut bytes = Vec::with_capacity(MAX_PLAN_FILE_PREVIEW_BYTES + 1);
                    let mut limited = file.take((MAX_PLAN_FILE_PREVIEW_BYTES + 1) as u64);
                    limited.read_to_end(&mut bytes).await?;
                    Ok::<_, std::io::Error>((metadata.len(), bytes))
                }
                .await;

                match read_preview {
                    Ok((total_bytes, mut bytes)) => {
                        let truncated = total_bytes > MAX_PLAN_FILE_PREVIEW_BYTES as u64;
                        bytes.truncate(MAX_PLAN_FILE_PREVIEW_BYTES);
                        // If a valid UTF-8 codepoint was split by the byte
                        // limit, back up to its start rather than rendering a
                        // replacement character at the end of the preview.
                        if truncated {
                            while std::str::from_utf8(&bytes).is_err() {
                                bytes.pop();
                            }
                        }
                        let preview = String::from_utf8_lossy(&bytes);
                        let note = if truncated {
                            format!(
                                "\n\n[File truncated: {total_bytes} total bytes, showing the first {} bytes]",
                                bytes.len()
                            )
                        } else {
                            String::new()
                        };
                        Ok(ToolOutput::new(format!(
                            "📄 {} ({total_bytes} bytes):\n\n{}{note}",
                            full_path.display(),
                            preview
                        )))
                    }
                    Err(e) => Ok(ToolOutput::new(format!(
                        "Error reading {}: {e}",
                        full_path.display()
                    ))),
                }
            }
            "list_dir" => {
                let path = input.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let full_path = ctx.resolve_path_guarded(Path::new(path))?;

                let list_directory = async {
                    let mut entries = tokio::fs::read_dir(&full_path).await?;
                    let mut dirs = Vec::new();
                    let mut files = Vec::new();
                    let mut truncated = false;
                    let mut visible_entries = 0usize;
                    let mut scanned_entries = 0usize;
                    while let Some(entry) = entries.next_entry().await? {
                        scanned_entries += 1;
                        if scanned_entries > MAX_PLAN_DIRECTORY_ENTRIES * 4 {
                            truncated = true;
                            break;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.starts_with('.') {
                            continue;
                        }
                        if visible_entries == MAX_PLAN_DIRECTORY_ENTRIES {
                            truncated = true;
                            break;
                        }
                        visible_entries += 1;
                        let metadata = entry.metadata().await.ok();
                        let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                        let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
                        if is_dir {
                            dirs.push(format!("  📁 {name}/"));
                        } else {
                            let size_str = if size > 1024 * 1024 {
                                format!(" ({:.1}MB)", size as f64 / 1024.0 / 1024.0)
                            } else if size > 1024 {
                                format!(" ({:.1}KB)", size as f64 / 1024.0)
                            } else {
                                format!(" ({size}B)")
                            };
                            files.push(format!("  📄 {name}{size_str}"));
                        }
                    }
                    Ok::<_, std::io::Error>((dirs, files, truncated))
                }
                .await;

                match list_directory {
                    Ok((mut dirs, mut files, truncated)) => {
                        dirs.sort();
                        files.sort();
                        let mut output = format!(
                            "📁 {} ({} dirs, {} files{}):\n\n",
                            full_path.display(),
                            dirs.len(),
                            files.len(),
                            if truncated {
                                ", first 500 entries shown"
                            } else {
                                ""
                            }
                        );
                        for d in &dirs {
                            output.push_str(d);
                            output.push('\n');
                        }
                        for f in &files {
                            output.push_str(f);
                            output.push('\n');
                        }
                        Ok(ToolOutput::new(output))
                    }
                    Err(e) => Ok(ToolOutput::new(format!(
                        "Error listing {}: {e}",
                        full_path.display()
                    ))),
                }
            }
            "search" => {
                let pattern = input.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
                if pattern.is_empty() {
                    return Ok(ToolOutput::new("Error: 'pattern' required.".to_string()));
                }

                let mut command = tokio::process::Command::new("rg");
                crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
                command.args([
                    "--line-number",
                    "--no-heading",
                    "--color=never",
                    "--max-columns=400",
                    "--max-columns-preview",
                    // Restrict per-file output as a second guard in addition
                    // to the shared process capture cap.
                    "--max-count=31",
                    "--glob=*.rs",
                    "--glob=*.ts",
                    "--glob=*.js",
                    "--glob=*.py",
                    "--glob=*.go",
                    "--glob=*.toml",
                    "--glob=*.json",
                    "--glob=*.yaml",
                    "--glob=*.yml",
                    "--glob=*.md",
                    "--",
                    pattern,
                    &workdir,
                ]);
                let output = super::recon_common::run_command_bounded(
                    command,
                    "ripgrep",
                    Duration::from_secs(30),
                )
                .await;

                match output {
                    Ok(out) if out.status.success() || out.status.code() == Some(1) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let lines: Vec<&str> = stdout.lines().collect();
                        let shown = lines.len().min(30);
                        let display = if shown == 0 {
                            "0 matches.".to_string()
                        } else {
                            let count = if lines.len() > 30 {
                                format!("{} matches (showing first 30)", lines.len())
                            } else {
                                format!("{} matches", lines.len())
                            };
                            format!("{count}:\n\n{}", lines[..shown].join("\n"))
                        };
                        Ok(ToolOutput::new(display))
                    }
                    Ok(out) => {
                        let detail = String::from_utf8_lossy(&out.stderr);
                        let detail = if detail.trim().is_empty() {
                            String::from_utf8_lossy(&out.stdout).into_owned()
                        } else {
                            detail.into_owned()
                        };
                        Ok(ToolOutput::new(format!(
                            "Search failed ({}): {}",
                            out.status,
                            crate::alphacode_core::util::truncate_str(detail.trim(), 800)
                        )))
                    }
                    Err(error) => Ok(ToolOutput::new(format!("Search error: {error}"))),
                }
            }
            "analyze" => {
                let query = input
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("general");

                let mut output = String::from("🔍 Project Analysis:\n\n");

                const MAX_ANALYZED_ENTRIES: usize = 2_000;
                let mut counts: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                let mut entries_scanned = 0usize;
                let mut analysis_truncated = false;
                if let Ok(mut entries) = tokio::fs::read_dir(&workdir_path).await {
                    loop {
                        let entry = match entries.next_entry().await {
                            Ok(Some(entry)) => entry,
                            Ok(None) | Err(_) => break,
                        };
                        entries_scanned += 1;
                        if entries_scanned > MAX_ANALYZED_ENTRIES {
                            analysis_truncated = true;
                            break;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.starts_with('.') || name == "target" || name == "node_modules" {
                            continue;
                        }
                        let ext = Path::new(&name)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("other")
                            .to_string();
                        *counts.entry(ext).or_insert(0) += 1;
                    }
                }

                output.push_str("File types:\n");
                let mut sorted: Vec<_> = counts.into_iter().collect();
                sorted.sort_by(|a, b| b.1.cmp(&a.1));
                for (ext, count) in sorted.iter().take(15) {
                    output.push_str(&format!("  .{ext}: {count} files\n"));
                }
                if analysis_truncated {
                    output.push_str("\nAnalysis was capped after 2,000 directory entries.\n");
                }

                output.push_str(&format!("\nQuery: {query}"));
                output.push_str(
                    "\n\nNote: This is a read-only analysis. Use other tools to make changes.",
                );

                Ok(ToolOutput::new(output))
            }
            "summary" => {
                let mut output = String::from("📋 Plan Mode Summary:\n\n");
                output.push_str("This is a READ-ONLY exploration tool.\n\n");
                output.push_str("Available actions:\n");
                output.push_str(
                    "  • set_steps - Record the structured plan (ordered steps + status)\n",
                );
                output.push_str("  • show - Render the plan, counts and next step\n");
                output.push_str("  • update_step - Move one step's status\n");
                output.push_str("  • read_file - Read a file's contents\n");
                output.push_str("  • list_dir - List directory contents\n");
                output.push_str("  • search - Search for patterns in code\n");
                output.push_str("  • analyze - Analyze project structure\n");
                output.push_str("  • summary - Show this help\n\n");
                output.push_str(
                    "Use set_steps before multi-step work; update_step as steps complete.\n",
                );
                output.push_str(
                    "Exploration never modifies workspace files; only plan state is written.",
                );

                Ok(ToolOutput::new(output))
            }
            _ => Ok(ToolOutput::new(format!(
                "Unknown action '{action}'. Use: set_steps, show, update_step, read_file, list_dir, search, analyze, summary."
            ))),
        }
    }
}

// ── Structured plan state ────────────────────────────────────────────
//
// Steps are TodoItems in the durable per-session store, group-tagged
// `plan`. Replacing the plan preserves non-plan todos (the todo tool's
// list is not collateral), and a step re-sent with the same id keeps
// its recorded confidence history.

use crate::alphacode_app_core::todo::{TodoItem, load_todos, save_todos};

fn plan_steps_of(todos: &[TodoItem]) -> Vec<TodoItem> {
    todos
        .iter()
        .filter(|todo| todo.group.as_deref() == Some(PLAN_GROUP))
        .cloned()
        .collect()
}

/// Parse and validate `steps` against the ids that will coexist with
/// them. Pure: no storage access, so the rules are unit-testable.
fn parse_plan_steps(
    input: &Value,
    existing: &[TodoItem],
) -> std::result::Result<Vec<TodoItem>, String> {
    let raw = input.get("steps").and_then(Value::as_array).ok_or(
        "set_steps requires `steps`: an array of {content, status?, priority?, blocked_by?}",
    )?;
    if raw.is_empty() || raw.len() > MAX_PLAN_STEPS {
        return Err(format!(
            "set_steps needs 1..={MAX_PLAN_STEPS} steps, got {}",
            raw.len()
        ));
    }
    let preserved_ids: std::collections::HashSet<&str> = existing
        .iter()
        .filter(|todo| todo.group.as_deref() != Some(PLAN_GROUP))
        .map(|todo| todo.id.as_str())
        .collect();
    let mut steps: Vec<TodoItem> = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let content = item
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|content| !content.is_empty())
            .ok_or_else(|| format!("step {} needs non-empty `content`", index + 1))?;
        if content.chars().count() > MAX_PLAN_STEP_CHARS {
            return Err(format!(
                "step {} content exceeds {MAX_PLAN_STEP_CHARS} characters",
                index + 1
            ));
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("step-{}", index + 1));
        if steps.iter().any(|step: &TodoItem| step.id == id) {
            return Err(format!("duplicate step id `{id}`"));
        }
        if preserved_ids.contains(id.as_str()) {
            return Err(format!(
                "step id `{id}` collides with an existing non-plan todo; pick another id"
            ));
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        if !PLAN_STATUSES.contains(&status) {
            return Err(format!(
                "step `{id}` status must be one of {}, got `{status}`",
                PLAN_STATUSES.join("/")
            ));
        }
        let priority = item
            .get("priority")
            .and_then(Value::as_str)
            .unwrap_or("medium");
        if !matches!(priority, "high" | "medium" | "low") {
            return Err(format!("step `{id}` priority must be high/medium/low"));
        }
        let blocked_by: Vec<String> = item
            .get("blocked_by")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if blocked_by.iter().any(|blocker| blocker == &id) {
            return Err(format!("step `{id}` cannot be blocked by itself"));
        }
        let completion_confidence = item
            .get("completion_confidence")
            .and_then(Value::as_u64)
            .map(|score| score.min(100) as u8);
        if status == "completed" && completion_confidence.is_none() {
            return Err(format!(
                "step `{id}` is completed without completion_confidence (0-100, \
                 evidence-backed); keep it open if the work is unverified"
            ));
        }
        // Re-sent step: keep its recorded confidence trail.
        let prior = existing.iter().find(|todo| todo.id == id);
        steps.push(TodoItem {
            content: content.to_string(),
            status: status.to_string(),
            priority: priority.to_string(),
            id,
            group: Some(PLAN_GROUP.to_string()),
            confidence: prior.and_then(|todo| todo.confidence),
            completion_confidence: if status == "completed" {
                completion_confidence
            } else {
                None
            },
            confidence_history: prior
                .map(|todo| todo.confidence_history.clone())
                .unwrap_or_default(),
            blocked_by,
            assigned_to: prior.and_then(|todo| todo.assigned_to.clone()),
        });
    }
    // Dependencies must resolve inside the plan or the preserved list,
    // and must not cycle: a cyclic plan has no next step, ever.
    let known: std::collections::HashSet<&str> = steps
        .iter()
        .map(|step| step.id.as_str())
        .chain(preserved_ids.iter().copied())
        .collect();
    for step in &steps {
        for blocker in &step.blocked_by {
            if !known.contains(blocker.as_str()) {
                return Err(format!(
                    "step `{}` is blocked_by unknown id `{blocker}`",
                    step.id
                ));
            }
        }
    }
    if let Some(cycle) = plan_cycle(&steps) {
        return Err(format!("plan steps form a dependency cycle at `{cycle}`"));
    }
    Ok(steps)
}

fn plan_cycle(steps: &[TodoItem]) -> Option<String> {
    fn visit(
        id: &str,
        steps: &[TodoItem],
        state: &mut std::collections::HashMap<String, u8>,
    ) -> Option<String> {
        match state.get(id) {
            Some(1) => return Some(id.to_string()),
            Some(_) => return None,
            None => {}
        }
        state.insert(id.to_string(), 1);
        if let Some(step) = steps.iter().find(|step| step.id == id) {
            for blocker in &step.blocked_by {
                if let Some(cycle) = visit(blocker, steps, state) {
                    return Some(cycle);
                }
            }
        }
        state.insert(id.to_string(), 2);
        None
    }
    let mut state = std::collections::HashMap::new();
    steps
        .iter()
        .find_map(|step| visit(&step.id, steps, &mut state))
}

/// Move one step's status in place. Pure over the loaded list.
fn apply_step_update(
    todos: &mut [TodoItem],
    step_id: &str,
    status: &str,
    completion_confidence: Option<u8>,
) -> std::result::Result<(), String> {
    if !PLAN_STATUSES.contains(&status) {
        return Err(format!(
            "status must be one of {}, got `{status}`",
            PLAN_STATUSES.join("/")
        ));
    }
    if status == "completed" && completion_confidence.is_none() {
        return Err(
            "completing a step requires completion_confidence (0-100, evidence-backed); \
             keep it open if the work is unverified"
                .to_string(),
        );
    }
    let step = todos
        .iter_mut()
        .find(|todo| todo.id == step_id)
        .ok_or_else(|| format!("no plan step or todo with id `{step_id}`; use show to list ids"))?;
    step.status = status.to_string();
    step.completion_confidence = if status == "completed" {
        completion_confidence
    } else {
        None
    };
    Ok(())
}

/// Render steps with counts and the next actionable step: the first
/// in-progress step, else the first pending step whose blockers are
/// all completed, else the first blocked step (named as blocked).
fn render_plan(steps: &[TodoItem]) -> String {
    if steps.is_empty() {
        return "No plan steps set. Use set_steps with ordered steps before multi-step work."
            .to_string();
    }
    let completed: std::collections::HashSet<&str> = steps
        .iter()
        .filter(|step| step.status == "completed")
        .map(|step| step.id.as_str())
        .collect();
    let count = |status: &str| steps.iter().filter(|step| step.status == status).count();
    let mut out = format!(
        "Plan: {}/{} completed, {} in progress, {} pending, {} blocked, {} cancelled\n",
        count("completed"),
        steps.len(),
        count("in_progress"),
        count("pending"),
        count("blocked"),
        count("cancelled")
    );
    for (index, step) in steps.iter().enumerate() {
        let blocked_note = if step.status != "completed"
            && step
                .blocked_by
                .iter()
                .any(|blocker| !completed.contains(blocker.as_str()))
        {
            format!(" (blocked by: {})", step.blocked_by.join(", "))
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{}. [{}] {} — {}{}\n",
            index + 1,
            step.status,
            step.id,
            step.content,
            blocked_note
        ));
    }
    let next = steps
        .iter()
        .find(|step| step.status == "in_progress")
        .or_else(|| {
            steps.iter().find(|step| {
                step.status == "pending"
                    && step
                        .blocked_by
                        .iter()
                        .all(|blocker| completed.contains(blocker.as_str()))
            })
        });
    match next {
        Some(step) => out.push_str(&format!("Next: {} — {}", step.id, step.content)),
        None if steps
            .iter()
            .all(|step| matches!(step.status.as_str(), "completed" | "cancelled")) =>
        {
            out.push_str("Next: none — plan complete.")
        }
        None => out.push_str("Next: none actionable — remaining steps are blocked."),
    }
    out
}

fn set_plan_steps(input: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
    let existing = load_todos(&ctx.session_id)?;
    let steps = parse_plan_steps(input, &existing).map_err(anyhow::Error::msg)?;
    let mut merged: Vec<TodoItem> = existing
        .into_iter()
        .filter(|todo| todo.group.as_deref() != Some(PLAN_GROUP))
        .collect();
    merged.extend(steps.iter().cloned());
    save_todos(&ctx.session_id, &merged)?;
    Ok(ToolOutput::new(format!(
        "Plan recorded ({} step(s), durable for this session).\n{}",
        steps.len(),
        render_plan(&steps)
    )))
}

fn show_plan(ctx: &ToolContext) -> Result<ToolOutput> {
    let todos = load_todos(&ctx.session_id)?;
    let steps = plan_steps_of(&todos);
    if !steps.is_empty() {
        return Ok(ToolOutput::new(render_plan(&steps)));
    }
    if todos.is_empty() {
        return Ok(ToolOutput::new(render_plan(&[])));
    }
    Ok(ToolOutput::new(format!(
        "No plan steps set; showing the session todo list as the current plan.\n{}",
        render_plan(&todos)
    )))
}

fn update_plan_step(input: &Value, ctx: &ToolContext) -> Result<ToolOutput> {
    let step_id = input
        .get("step_id")
        .or_else(|| input.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("update_step requires `step_id`"))?;
    let status = input
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("update_step requires `status`"))?;
    let completion_confidence = input
        .get("completion_confidence")
        .and_then(Value::as_u64)
        .map(|score| score.min(100) as u8);
    let mut todos = load_todos(&ctx.session_id)?;
    apply_step_update(&mut todos, step_id, status, completion_confidence)
        .map_err(anyhow::Error::msg)?;
    save_todos(&ctx.session_id, &todos)?;
    let steps = plan_steps_of(&todos);
    let shown = if steps.is_empty() { &todos } else { &steps };
    Ok(ToolOutput::new(format!(
        "Step `{step_id}` -> {status}.\n{}",
        render_plan(shown)
    )))
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    fn steps_input() -> Value {
        json!({"steps": [
            {"id": "a", "content": "Read the code", "status": "completed", "completion_confidence": 95},
            {"id": "b", "content": "Patch it", "status": "in_progress", "blocked_by": ["a"]},
            {"id": "c", "content": "Verify", "blocked_by": ["b"]}
        ]})
    }

    #[test]
    fn parse_and_render_structured_plan() {
        let steps = parse_plan_steps(&steps_input(), &[]).unwrap();
        assert_eq!(steps.len(), 3);
        assert!(steps.iter().all(|s| s.group.as_deref() == Some(PLAN_GROUP)));
        let rendered = render_plan(&steps);
        assert!(rendered.contains("1/3 completed"), "{rendered}");
        assert!(
            rendered.contains("[in_progress] b — Patch it"),
            "{rendered}"
        );
        assert!(rendered.contains("(blocked by: b)"), "{rendered}");
        assert!(rendered.contains("Next: b — Patch it"), "{rendered}");
    }

    #[test]
    fn parse_rejects_cycles_unknown_blockers_and_unproven_completion() {
        let cycle = json!({"steps": [
            {"id": "a", "content": "A", "blocked_by": ["b"]},
            {"id": "b", "content": "B", "blocked_by": ["a"]}
        ]});
        assert!(parse_plan_steps(&cycle, &[]).unwrap_err().contains("cycle"));
        let unknown = json!({"steps": [{"id": "a", "content": "A", "blocked_by": ["nope"]}]});
        assert!(
            parse_plan_steps(&unknown, &[])
                .unwrap_err()
                .contains("unknown id")
        );
        let unproven = json!({"steps": [{"id": "a", "content": "A", "status": "completed"}]});
        assert!(
            parse_plan_steps(&unproven, &[])
                .unwrap_err()
                .contains("completion_confidence")
        );
        assert!(parse_plan_steps(&json!({"steps": []}), &[]).is_err());
    }

    #[test]
    fn update_step_moves_status_and_reopen_clears_score() {
        let mut steps = parse_plan_steps(&steps_input(), &[]).unwrap();
        assert!(apply_step_update(&mut steps, "b", "completed", None).is_err());
        apply_step_update(&mut steps, "b", "completed", Some(90)).unwrap();
        assert_eq!(steps[1].completion_confidence, Some(90));
        assert!(render_plan(&steps).contains("Next: c — Verify"));
        apply_step_update(&mut steps, "b", "pending", None).unwrap();
        assert_eq!(steps[1].completion_confidence, None);
        assert!(apply_step_update(&mut steps, "missing", "pending", None).is_err());
    }
}
