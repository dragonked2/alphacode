use super::diff_utils::{
    DIFF_MAX_INPUT_BYTES, build_file_touch_preview, file_within_diff_size_limit,
    generate_diff_summary, generate_diff_summary_bounded, path_identity, read_editable_text,
    remove_file_if_matches, write_text_atomically,
};
use super::edit::normalize_replacement_line_endings;
use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, FileOp, FileTouch};
use crate::alphacode_tool_core::io_error_with_path;
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

pub struct ApplyPatchTool;

impl ApplyPatchTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct ApplyPatchInput {
    #[serde(default)]
    intent: Option<String>,
}

/// Pull the patch text out of a raw input object, accepting the common key
/// aliases models actually send (`patch`, `content`, `diff`, ...). Returns a
/// descriptive error listing the received keys when nothing matches, so the
/// model can correct the call instead of repeating it byte-identically until
/// the repeat guard refuses it.
fn extract_patch_text(input: &Value) -> Result<(String, Option<String>), anyhow::Error> {
    if let Some(obj) = input.as_object() {
        for key in [
            "patch_text",
            "patch",
            "patch_content",
            "content",
            "diff",
            "text",
        ] {
            if let Some(value) = obj.get(key).and_then(|v| v.as_str()) {
                let intent = obj
                    .get("intent")
                    .and_then(|v| v.as_str())
                    .filter(|the_intent| *the_intent != value)
                    .map(str::to_string);
                return Ok((value.to_string(), intent));
            }
        }
        // Rescue: a confused model often files the whole patch body under the
        // wrong key — most often `intent`, which (until its description was
        // fixed to say "optional") models read as the required field. When a
        // string value anywhere in the object actually looks like a patch,
        // accept it instead of bouncing the call for another round trip.
        for (key, value) in obj {
            let Some(text) = value.as_str() else {
                continue;
            };
            if looks_like_patch_body(text) {
                crate::logging::warn(&format!(
                    "apply_patch: patch body recovered from non-standard key '{key}'"
                ));
                let intent = (key != "intent")
                    .then_some("intent")
                    .and_then(|intent_key| obj.get(intent_key))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                return Ok((text.to_string(), intent));
            }
        }
        anyhow::bail!(
            "missing field `patch_text`. {}. \
             The patch body itself belongs under `patch_text`; `intent` and similar \
             labels are optional metadata, not the patch. Send the patch as a string \
             under `patch_text`, e.g. \
             {{\"patch_text\": \"*** Begin Patch\\n*** Update File: a.txt\\n@@\\n- old\\n+ new\\n*** End Patch\"}}",
            super::describe_received_arguments(input)
        );
    }
    anyhow::bail!(
        "missing field `patch_text`: expected a JSON object with a `patch_text` string, \
         e.g. {{\"patch_text\": \"*** Begin Patch\\n*** End Patch\"}}"
    );
}

/// Heuristic for "this string value is a patch body, whatever key it came in
/// under". Strict enough that ordinary prose (`intent` labels) never matches:
/// either a well-known patch banner, or a context/hunk marker plus added or
/// removed lines.
fn looks_like_patch_body(text: &str) -> bool {
    let trimmed = text.trim_start();
    if trimmed.starts_with("*** Begin Patch") {
        return true;
    }
    if trimmed.starts_with("diff --git") {
        return true;
    }
    (text.contains("@@") && (text.contains("\n+") || text.contains("\n-")))
        || (text.contains("--- ") && text.contains("+++ "))
}

#[cfg(test)]
mod extract_tests {
    use super::{ApplyPatchTool, Tool, extract_patch_text};
    use serde_json::json;

    #[test]
    fn intent_only_patch_body_is_rescued() {
        let patch = "*** Begin Patch\n*** Add File: a.txt\n+hello\n*** End Patch";
        let (text, intent) = extract_patch_text(&json!({ "intent": patch }))
            .expect("patch-shaped value under `intent` should be rescued");
        assert!(text.contains("*** Begin Patch"));
        assert!(intent.is_none());
    }

    #[test]
    fn rescue_keeps_real_intent_when_patch_sits_elsewhere() {
        let patch = "*** Begin Patch\n*** Add File: a.txt\n+hello\n*** End Patch";
        let (text, intent) = extract_patch_text(&json!({
            "intent": "add a demo file",
            "note": patch,
        }))
        .expect("patch-shaped value should be rescued");
        assert!(text.contains("*** Begin Patch"));
        assert_eq!(intent.as_deref(), Some("add a demo file"));
    }

    #[test]
    fn intent_bookkeeping_is_not_mistaken_for_a_patch() {
        let error = extract_patch_text(&json!({
            "intent": "fix the login bug by editing the auth module"
        }))
        .expect_err("prose under `intent` is not a patch");
        let message = error.to_string();
        assert!(message.contains("missing field `patch_text`"), "{message}");
        assert!(
            message.contains("`intent` and similar labels are optional metadata"),
            "{message}"
        );
    }

    #[test]
    fn patch_tool_description_recommends_workspace_relative_paths() {
        let tool = ApplyPatchTool::new();
        let description = tool.description();
        assert!(description.contains("workspace-relative paths"));
        assert!(description.contains("not absolute host paths"));
    }

    #[test]
    fn empty_arguments_error_names_the_required_field() {
        let error = extract_patch_text(&serde_json::Value::Object(serde_json::Map::new()))
            .expect_err("empty object cannot carry a patch");
        assert!(error.to_string().contains("patch_text"), "{error}");
    }
}

#[derive(Debug, Clone)]
struct UpdateFileChunk {
    change_context: Option<String>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    is_end_of_file: bool,
}

#[derive(Debug)]
#[expect(
    clippy::enum_variant_names,
    reason = "patch variants intentionally mirror unified diff file-level operations for readability"
)]
enum PatchHunk {
    AddFile {
        path: String,
        contents: String,
    },
    DeleteFile {
        path: String,
    },
    UpdateFile {
        path: String,
        move_to: Option<String>,
        chunks: Vec<UpdateFileChunk>,
    },
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &str {
        "Apply a Codex-style patch (*** Begin Patch / *** End Patch). Each file replacement is atomic and protected paths are preflighted before changes begin; a multi-file patch can still partially apply if an operation fails, and the result reports every applied and failed path. Use workspace-relative paths with forward slashes in patch headers (for example, src/module.rs), not absolute host paths. Prefer over patch or individual edits for multi-file changes."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["patch_text"],
            "properties": {
                "patch_text": {
                    "type": "string",
                    "description": "Patch text."
                },
                "intent": super::intent_schema_property()
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Tolerant extraction first (alias-aware error), then strict struct for
        // the remaining optional fields.
        let (patch_text, intent) = extract_patch_text(&input)?;
        let intent = intent.or_else(|| {
            super::serde_coerce::from_value_ref::<ApplyPatchInput>(&input)
                .ok()
                .and_then(|p| p.intent)
        });
        // `patch_text` is guaranteed present by extract_patch_text; rebuild the
        // struct so downstream `params.intent` uses keep working unchanged.
        let params = ApplyPatchInput { intent };
        let hunks = parse_apply_patch(&patch_text)?;

        // Pre-flight: deny catastrophic targets BEFORE any writes (atomic safety).
        // Previously only DeleteFile was checked; Add/Update/Move could overwrite
        // /etc/cron.d/x etc. while bypassing the bash gate. Abort whole patch
        // if any target is protected so we never leave a half-applied patch.
        let risk_ctx =
            crate::alphacode_command_risk::RiskContext::from_env(ctx.working_dir.clone());
        // A path may appear in several syntactically distinct directives (or
        // through aliases such as `a/../b`). Preflight each resolved target
        // once and reject conflicts before applying anything; otherwise an
        // Add followed by Update/Delete can pass the initial checks and fail
        // only after the first directive has already changed the filesystem.
        let mut claimed_paths = HashSet::new();
        for hunk in &hunks {
            let targets: Vec<&String> = match hunk {
                PatchHunk::AddFile { path, .. } => vec![path],
                PatchHunk::DeleteFile { path } => vec![path],
                PatchHunk::UpdateFile { path, move_to, .. } => {
                    let mut v = vec![path];
                    if let Some(dest) = move_to {
                        v.push(dest);
                    }
                    v
                }
            };
            for target in targets {
                let resolved = ctx.resolve_path_guarded(Path::new(target))?;
                if !claimed_paths.insert(path_identity(&resolved)) {
                    anyhow::bail!(
                        "Patch contains conflicting directives for '{}'. No changes applied.",
                        target
                    );
                }
                if crate::alphacode_command_risk::is_catastrophic_target(&resolved, &risk_ctx) {
                    return Err(anyhow::anyhow!(
                        "Refused: '{}' resolves to a protected path and must never be touched by an agent ({}). No changes applied.",
                        target,
                        resolved.display()
                    ));
                }
            }

            match hunk {
                PatchHunk::AddFile { path, .. } => {
                    let resolved = ctx.resolve_path_guarded(Path::new(path))?;
                    if tokio::fs::try_exists(&resolved).await? {
                        anyhow::bail!(
                            "Refusing to add '{}': the destination already exists. No changes applied.",
                            path
                        );
                    }
                }
                PatchHunk::UpdateFile {
                    path,
                    move_to: Some(dest),
                    ..
                } => {
                    let source = ctx.resolve_path_guarded(Path::new(path))?;
                    let destination = ctx.resolve_path_guarded(Path::new(dest))?;
                    if source == destination {
                        anyhow::bail!(
                            "Refusing to move '{}' onto itself. No changes applied.",
                            path
                        );
                    }
                    if tokio::fs::try_exists(&destination).await? {
                        anyhow::bail!(
                            "Refusing to move '{}' to '{}': the destination already exists. No changes applied.",
                            path,
                            dest
                        );
                    }
                }
                _ => {}
            }
        }

        let mut results = Vec::new();
        let mut touched_paths = Vec::new();
        let mut failed_count = 0usize;

        for hunk in &hunks {
            match hunk {
                PatchHunk::AddFile { path, contents } => {
                    let resolved = ctx.resolve_path_guarded(Path::new(path))?;
                    if let Some(parent) = resolved.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                    write_new_file(&resolved, contents).await?;
                    let diff = generate_diff_summary_bounded("", contents);
                    publish_file_touch(
                        &ctx,
                        &resolved,
                        path,
                        "created",
                        &diff,
                        params.intent.as_deref(),
                    );
                    touched_paths.push(path.clone());
                    if diff.is_empty() {
                        results.push(format!("✓ {}: created", path));
                    } else {
                        results.push(format!("✓ {}: created\n{}", path, diff));
                    }
                }
                PatchHunk::DeleteFile { path } => {
                    let resolved = ctx.resolve_path_guarded(Path::new(path))?;
                    // Defense-in-depth: pre-flight above already denied catastrophic
                    // targets for the whole patch, but re-check here in case of
                    // TOCTOU / future code paths that skip pre-flight.
                    let risk_ctx = crate::alphacode_command_risk::RiskContext::from_env(
                        ctx.working_dir.clone(),
                    );
                    if crate::alphacode_command_risk::is_catastrophic_target(&resolved, &risk_ctx) {
                        results.push(format!(
                            "✗ {}: refused, this path is protected and must never \
                             be deleted by an agent",
                            path
                        ));
                        failed_count += 1;
                        continue;
                    }
                    let can_diff = file_within_diff_size_limit(&resolved).await;
                    let old_contents = if can_diff {
                        tokio::fs::read_to_string(&resolved)
                            .await
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let deletion = if can_diff {
                        remove_file_if_matches(&resolved, &old_contents).await
                    } else {
                        tokio::fs::remove_file(&resolved).await
                    };
                    if deletion.is_ok() {
                        let diff = if can_diff {
                            generate_diff_summary(&old_contents, "")
                        } else {
                            format!(
                                "(diff skipped: file exceeds the {} KB diff limit)",
                                DIFF_MAX_INPUT_BYTES / 1024
                            )
                        };
                        publish_file_touch(
                            &ctx,
                            &resolved,
                            path,
                            "deleted",
                            &diff,
                            params.intent.as_deref(),
                        );
                        touched_paths.push(path.clone());
                        if diff.is_empty() {
                            results.push(format!("✓ {}: deleted", path));
                        } else {
                            results.push(format!("✓ {}: deleted\n{}", path, diff));
                        }
                    } else {
                        results.push(format!("✗ {}: failed to delete", path));
                        failed_count += 1;
                    }
                }
                PatchHunk::UpdateFile {
                    path,
                    move_to,
                    chunks,
                } => {
                    let resolved = ctx.resolve_path_guarded(Path::new(path))?;
                    match apply_update_chunks(&resolved, chunks)
                        .await
                        .map_err(|e| io_error_with_path(&ctx, Path::new(path), &resolved, e))
                    {
                        Ok((old_contents, new_contents)) => {
                            let diff = generate_diff_summary_bounded(&old_contents, &new_contents);
                            if let Some(dest) = move_to {
                                let dest_resolved = ctx.resolve_path_guarded(Path::new(dest))?;
                                if resolved == dest_resolved {
                                    anyhow::bail!("Refusing to move '{}' onto itself.", path);
                                }
                                if let Some(parent) = dest_resolved.parent() {
                                    tokio::fs::create_dir_all(parent).await?;
                                }
                                write_new_file(&dest_resolved, &new_contents).await?;
                                if let Err(error) =
                                    remove_file_if_matches(&resolved, &old_contents).await
                                {
                                    if let Err(cleanup_error) =
                                        tokio::fs::remove_file(&dest_resolved).await
                                    {
                                        crate::logging::warn(&format!(
                                            "[tool:apply_patch] failed to roll back move destination {} after source removal failed: {}",
                                            dest_resolved.display(),
                                            cleanup_error
                                        ));
                                    }
                                    return Err(error).with_context(|| {
                                        format!(
                                            "failed to remove move source {}; destination rollback was attempted",
                                            resolved.display()
                                        )
                                    });
                                }
                                publish_file_touch(
                                    &ctx,
                                    &resolved,
                                    path,
                                    "modified",
                                    &diff,
                                    params.intent.as_deref(),
                                );
                                publish_file_touch(
                                    &ctx,
                                    &dest_resolved,
                                    dest,
                                    "modified",
                                    &diff,
                                    params.intent.as_deref(),
                                );
                                touched_paths.push(path.clone());
                                touched_paths.push(dest.clone());
                                if diff.is_empty() {
                                    results.push(format!(
                                        "✓ {}: modified ({} hunks), moved to {}",
                                        path,
                                        chunks.len(),
                                        dest
                                    ));
                                } else {
                                    results.push(format!(
                                        "✓ {}: modified ({} hunks), moved to {}\n{}",
                                        path,
                                        chunks.len(),
                                        dest,
                                        diff
                                    ));
                                }
                            } else {
                                write_text_atomically(&resolved, &old_contents, &new_contents)
                                    .await?;
                                publish_file_touch(
                                    &ctx,
                                    &resolved,
                                    path,
                                    "modified",
                                    &diff,
                                    params.intent.as_deref(),
                                );
                                touched_paths.push(path.clone());
                                if diff.is_empty() {
                                    results.push(format!(
                                        "✓ {}: modified ({} hunks)",
                                        path,
                                        chunks.len()
                                    ));
                                } else {
                                    results.push(format!(
                                        "✓ {}: modified ({} hunks)\n{}",
                                        path,
                                        chunks.len(),
                                        diff
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            results.push(format!("✗ {}: {}", path, e));
                            failed_count += 1;
                        }
                    }
                }
            }
        }

        if results.is_empty() {
            Ok(ToolOutput::new("No changes applied"))
        } else if touched_paths.is_empty() {
            // All hunks failed — surface as Err so batch/automation counts it
            // as failure instead of masking behind Ok("✗ ...").
            return Err(anyhow::anyhow!(results.join("\n")));
        } else {
            // Structured metadata so agents/automation don't have to parse human text.
            let succeeded = touched_paths.len();
            let summary = format!(
                "{} succeeded, {} failed\n{}",
                succeeded,
                failed_count,
                results.join("\n")
            );
            let metadata = serde_json::json!({
                "tool": "apply_patch",
                "succeeded": succeeded,
                "failed": failed_count,
                "touched_paths": touched_paths,
            });
            let mut output = ToolOutput::new(summary).with_metadata(metadata);
            for path in touched_paths.iter().rev() {
                let resolved = ctx.resolve_path(Path::new(path));
                if tokio::fs::metadata(&resolved)
                    .await
                    .is_ok_and(|entry| entry.is_file())
                {
                    output = output.with_saved_file(&resolved);
                }
            }
            Ok(output.with_file_paths(touched_paths.iter()))
        }
    }
}

/// Create a new patch target without truncating an existing path if a race or
/// an overlapping hunk invalidates the pre-flight existence check.
async fn write_new_file(path: &Path, contents: &str) -> Result<()> {
    super::diff_utils::create_text_atomically(path, contents)
        .await
        .with_context(|| {
            format!(
                "failed to create patch target {} (the path may already exist)",
                path.display()
            )
        })
}

fn publish_file_touch(
    ctx: &ToolContext,
    resolved: &Path,
    display_path: &str,
    verb: &str,
    diff: &str,
    intent: Option<&str>,
) {
    let detail = build_file_touch_preview(diff);
    Bus::global().publish(BusEvent::FileTouch(FileTouch {
        session_id: ctx.session_id.clone(),
        path: resolved.to_path_buf(),
        op: FileOp::Edit,
        intent: intent
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        summary: Some(format!("{} via apply_patch", verb)),
        detail,
    }));
    let _ = display_path;
}

async fn apply_update_chunks(path: &Path, chunks: &[UpdateFileChunk]) -> Result<(String, String)> {
    // Same 64 MiB cap as edit/multiedit: this path previously read the
    // file unbounded, then allocated one String per line.
    let original_contents = read_editable_text(path).await?;
    let ended_with_newline = original_contents.ends_with('\n');
    let mut original_lines: Vec<&str> = original_contents.split('\n').collect();

    if original_lines.last().is_some_and(|line| line.is_empty()) {
        original_lines.pop();
    }

    let replacements = compute_replacements(&original_lines, path, chunks)?;
    let mut new_lines = apply_replacements(&original_lines, replacements);

    if ended_with_newline && !new_lines.last().is_some_and(|line| line.is_empty()) {
        new_lines.push(std::borrow::Cow::Borrowed(""));
    } else if !ended_with_newline && new_lines.last().is_some_and(|line| line.is_empty()) {
        new_lines.pop();
    }
    let mut joined = String::with_capacity(original_contents.len());
    for (index, line) in new_lines.iter().enumerate() {
        if index > 0 {
            joined.push('\n');
        }
        joined.push_str(line);
    }
    let new_contents = normalize_replacement_line_endings(&original_contents, &joined);
    Ok((original_contents, new_contents))
}

fn compute_replacements(
    original_lines: &[&str],
    path: &Path,
    chunks: &[UpdateFileChunk],
) -> Result<Vec<(usize, usize, Vec<String>)>> {
    let mut replacements: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut line_index: usize = 0;

    for chunk in chunks {
        if let Some(ctx_line) = &chunk.change_context {
            if let Some(idx) = seek_sequence(
                original_lines,
                std::slice::from_ref(ctx_line),
                line_index,
                false,
            ) {
                line_index = idx + 1;
            } else {
                anyhow::bail!(
                    "Failed to find context '{}' in {}",
                    ctx_line,
                    path.display()
                );
            }
        }

        if chunk.old_lines.is_empty() {
            let insertion_idx = if original_lines.last().is_some_and(|line| line.is_empty()) {
                original_lines.len() - 1
            } else {
                original_lines.len()
            };
            replacements.push((insertion_idx, 0, chunk.new_lines.clone()));
            continue;
        }

        let mut pattern: &[String] = &chunk.old_lines;
        let mut found = seek_sequence(original_lines, pattern, line_index, chunk.is_end_of_file);

        let mut new_slice: &[String] = &chunk.new_lines;

        if found.is_none() && pattern.last().is_some_and(String::is_empty) {
            pattern = &pattern[..pattern.len() - 1];
            if new_slice.last().is_some_and(String::is_empty) {
                new_slice = &new_slice[..new_slice.len() - 1];
            }
            found = seek_sequence(original_lines, pattern, line_index, chunk.is_end_of_file);
        }

        if let Some(start_idx) = found {
            replacements.push((start_idx, pattern.len(), new_slice.to_vec()));
            line_index = start_idx + pattern.len();
        } else {
            anyhow::bail!(
                "Failed to find expected lines in {}:\n{}",
                path.display(),
                chunk.old_lines.join("\n"),
            );
        }
    }

    replacements.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
    Ok(replacements)
}

/// Splice replacements into the line list in one pass. The previous
/// remove/insert-per-line shape memmoved the tail of the vector for
/// every changed line: O(lines * changed_lines) on large files.
/// Replacements are sorted; overlapping or out-of-bounds sets (which
/// `compute_replacements` should not produce) keep the old semantics.
fn apply_replacements<'a>(
    lines: &[&'a str],
    replacements: Vec<(usize, usize, Vec<String>)>,
) -> Vec<std::borrow::Cow<'a, str>> {
    let mut cursor = 0usize;
    let well_formed = replacements.iter().all(|(start, old_len, _)| {
        let ok = *start >= cursor && start + old_len <= lines.len();
        cursor = start + old_len;
        ok
    });
    if !well_formed {
        let mut owned: Vec<std::borrow::Cow<'a, str>> = lines
            .iter()
            .map(|line| std::borrow::Cow::Borrowed(*line))
            .collect();
        for (start_idx, old_len, new_segment) in replacements.iter().rev() {
            for _ in 0..*old_len {
                if *start_idx < owned.len() {
                    owned.remove(*start_idx);
                }
            }
            for (offset, new_line) in new_segment.iter().enumerate() {
                owned.insert(
                    start_idx + offset,
                    std::borrow::Cow::Owned(new_line.clone()),
                );
            }
        }
        return owned;
    }
    let added: usize = replacements
        .iter()
        .map(|(_, _, segment)| segment.len())
        .sum();
    let removed: usize = replacements.iter().map(|(_, old_len, _)| *old_len).sum();
    let mut result: Vec<std::borrow::Cow<'a, str>> =
        Vec::with_capacity(lines.len() - removed + added);
    let mut cursor = 0usize;
    for (start, old_len, segment) in replacements {
        result.extend(
            lines[cursor..start]
                .iter()
                .map(|line| std::borrow::Cow::Borrowed(*line)),
        );
        result.extend(segment.into_iter().map(std::borrow::Cow::Owned));
        cursor = start + old_len;
    }
    result.extend(
        lines[cursor..]
            .iter()
            .map(|line| std::borrow::Cow::Borrowed(*line)),
    );
    result
}

fn seek_sequence(lines: &[&str], pattern: &[String], start: usize, eof: bool) -> Option<usize> {
    if pattern.is_empty() {
        return Some(start);
    }

    if pattern.len() > lines.len() {
        return None;
    }

    let search_start = if eof && lines.len() >= pattern.len() {
        lines.len() - pattern.len()
    } else {
        start
    };

    // Anchor each pass on the first pattern line so windows that cannot
    // match are rejected with one comparison instead of a full scan of
    // the pattern at every offset.
    let last_start = lines.len() - pattern.len();
    for i in search_start..=last_start {
        if lines[i] == pattern[0]
            && lines[i..i + pattern.len()]
                .iter()
                .zip(pattern.iter())
                .all(|(line, wanted)| *line == wanted.as_str())
        {
            return Some(i);
        }
    }

    for i in search_start..=last_start {
        if lines[i].trim_end() != pattern[0].trim_end() {
            continue;
        }
        let mut ok = true;
        for (p_idx, pat) in pattern.iter().enumerate() {
            if lines[i + p_idx].trim_end() != pat.trim_end() {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
    }

    for i in search_start..=last_start {
        if lines[i].trim() != pattern[0].trim() {
            continue;
        }
        let mut ok = true;
        for (p_idx, pat) in pattern.iter().enumerate() {
            if lines[i + p_idx].trim() != pat.trim() {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
    }

    None
}

fn parse_apply_patch(input: &str) -> Result<Vec<PatchHunk>> {
    let lines: Vec<&str> = input.lines().collect();

    let start = lines
        .iter()
        .position(|l| l.trim() == "*** Begin Patch")
        .ok_or_else(|| anyhow::anyhow!("Patch must contain *** Begin Patch"))?;

    let mut hunks = Vec::new();
    let mut i = start + 1;

    while i < lines.len() {
        let line = lines[i].trim_end();
        if line.trim() == "*** End Patch" {
            break;
        }

        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let path = path.trim().to_string();
            i += 1;
            let mut contents = String::new();
            while i < lines.len() {
                let current = lines[i];
                if current.starts_with("*** ") {
                    break;
                }
                if let Some(added) = current.strip_prefix('+') {
                    contents.push_str(added);
                    contents.push('\n');
                }
                i += 1;
            }
            hunks.push(PatchHunk::AddFile { path, contents });
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            hunks.push(PatchHunk::DeleteFile {
                path: path.trim().to_string(),
            });
            i += 1;
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Update File: ") {
            let path = path.trim().to_string();
            i += 1;

            let mut move_to = None;
            if i < lines.len()
                && let Some(target) = lines[i].trim_end().strip_prefix("*** Move to: ")
            {
                move_to = Some(target.trim().to_string());
                i += 1;
            }

            let mut chunks = Vec::new();
            let mut is_first_chunk = true;

            while i < lines.len() {
                let current = lines[i].trim_end();

                if current.starts_with("*** ") && current != "*** End of File" {
                    break;
                }

                if current.trim().is_empty()
                    && !current.starts_with(' ')
                    && !current.starts_with('+')
                    && !current.starts_with('-')
                {
                    i += 1;
                    continue;
                }

                let change_context;
                if current == "@@" {
                    change_context = None;
                    i += 1;
                } else if let Some(ctx) = current.strip_prefix("@@ ") {
                    change_context = Some(ctx.to_string());
                    i += 1;
                } else if is_first_chunk {
                    change_context = None;
                } else {
                    break;
                }

                let mut old_lines = Vec::new();
                let mut new_lines = Vec::new();
                let mut is_end_of_file = false;
                let mut had_diff_lines = false;

                while i < lines.len() {
                    let cl = lines[i];

                    if cl == "*** End of File" {
                        is_end_of_file = true;
                        i += 1;
                        break;
                    }

                    if cl.starts_with("*** ") || cl.starts_with("@@") {
                        break;
                    }

                    if let Some(content) = cl.strip_prefix(' ') {
                        old_lines.push(content.to_string());
                        new_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if let Some(content) = cl.strip_prefix('+') {
                        new_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if let Some(content) = cl.strip_prefix('-') {
                        old_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if cl.is_empty() {
                        old_lines.push(String::new());
                        new_lines.push(String::new());
                        had_diff_lines = true;
                    } else {
                        if had_diff_lines {
                            break;
                        }
                        i += 1;
                        continue;
                    }

                    i += 1;
                }

                if had_diff_lines || change_context.is_some() {
                    chunks.push(UpdateFileChunk {
                        change_context,
                        old_lines,
                        new_lines,
                        is_end_of_file,
                    });
                }

                is_first_chunk = false;
            }

            if chunks.is_empty() {
                anyhow::bail!("Update file hunk for '{}' has no changes", path);
            }

            hunks.push(PatchHunk::UpdateFile {
                path,
                move_to,
                chunks,
            });
            continue;
        }

        i += 1;
    }

    if hunks.is_empty() {
        anyhow::bail!(
            "No valid patch directives found. Valid directives are: \
             *** Begin Patch, *** Update File: <path>, *** Add File: <path>, \
             *** Delete File: <path>, *** Move to: <path>, @@ hunks (lines prefixed \
             ' ', '-', or '+'), *** End Patch. Headers such as \
             '*** Update Test Expectation' are not directives."
        );
    }

    Ok(hunks)
}

#[cfg(test)]
mod replacement_tests {
    use super::{apply_replacements, parse_apply_patch, seek_sequence};

    #[test]
    fn apply_replacements_splices_sorted_segments() {
        let lines = ["a", "b", "c", "d", "e"];
        let result = apply_replacements(
            &lines,
            vec![
                (1, 1, vec!["B1".to_string(), "B2".to_string()]),
                (4, 1, vec![]),
                (5, 0, vec!["f".to_string()]),
            ],
        );
        let joined: Vec<&str> = result.iter().map(|line| line.as_ref()).collect();
        assert_eq!(joined, ["a", "B1", "B2", "c", "d", "f"]);
    }

    #[test]
    fn no_directives_error_lists_valid_vocabulary() {
        let err = parse_apply_patch(
            "*** Begin Patch\n*** Update Test Expectation\n@@\n- old\n+ new\n*** End Patch",
        )
        .unwrap_err()
        .to_string();
        for directive in [
            "*** Update File:",
            "*** Add File:",
            "*** Delete File:",
            "*** Move to:",
            "@@",
        ] {
            assert!(
                err.contains(directive),
                "error must list {directive}: {err}"
            );
        }
    }

    #[test]
    fn seek_sequence_anchored_passes_keep_fallback_order() {
        let lines = ["fn a() {", "    let x = 1;", "}", "fn b() {"];
        let pattern = vec!["let x = 1;".to_string()];
        assert_eq!(seek_sequence(&lines, &pattern, 0, false), Some(1));
        let exact = vec!["fn b() {".to_string()];
        assert_eq!(seek_sequence(&lines, &exact, 0, false), Some(3));
        assert_eq!(seek_sequence(&lines, &exact, 4, false), None);
    }
}
