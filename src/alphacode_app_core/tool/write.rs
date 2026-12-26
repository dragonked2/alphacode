use super::diff_utils::{
    DIFF_MAX_INPUT_BYTES, build_file_touch_preview, content_within_diff_size_limit,
    generate_diff_summary, replace_text_atomically,
};
use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, FileOp, FileTouch};
use crate::alphacode_tool_core::io_error_with_path;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct WriteTool;

impl WriteTool {
    pub fn new() -> Self {
        Self
    }
}

/// `intent`/`append` are only ever carried through to the file-touch event and
/// write mode, so the text fields that matter are recovered by the shared coercion ladder in
/// `execute` rather than by a single-shot `from_value`.
struct WriteInput {
    intent: Option<String>,
    file_path: String,
    content: String,
    append: bool,
}

#[derive(serde::Deserialize, Default)]
struct WriteOptions {
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    append: Option<bool>,
}

/// Whether the argument stream was cut short and the payload rebuilt from
/// what survived.
///
/// Incomplete arguments must never mutate a file, including append calls:
/// otherwise a smaller retry can silently duplicate an already-written prefix.
fn input_was_truncated(input: &Value) -> bool {
    input
        .get(crate::alphacode_message_types::TRUNCATED_INPUT_MARKER)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// File bodies are data: preserve exact whitespace and length, including empty
/// strings. Generic text coercion trims and caps values and is unsafe here.
///
/// The precedence and the case-insensitive key walk here are the
/// specification that [`take_input_content`] mirrors, and the tests
/// exercise the mirror. Keeping the reference implementation means the
/// precedence cannot drift from the version that actually moves the
/// payload; it is intentionally not called from the write path.
#[allow(dead_code)]
fn input_content(input: &Value) -> Option<&str> {
    match input {
        Value::Object(map) => {
            for key in [
                "content",
                "text",
                "data",
                "body",
                "file_content",
                "contents",
                "new_content",
                "newContent",
            ] {
                if let Some(value) = map.get(key).and_then(Value::as_str) {
                    return Some(value);
                }
                if let Some(value) = map
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .and_then(|(_, value)| value.as_str())
                {
                    return Some(value);
                }
            }
            None
        }
        Value::Array(items) if items.len() == 1 => input_content(&items[0]),
        _ => None,
    }
}

/// Move the body out of the owned payload instead of copying it.
/// Mirrors [`input_content`]'s key precedence exactly.
fn take_input_content(input: &mut Value) -> Option<String> {
    match input {
        Value::Object(map) => {
            for key in [
                "content",
                "text",
                "data",
                "body",
                "file_content",
                "contents",
                "new_content",
                "newContent",
            ] {
                // Exact key first, then the first case-insensitive key,
                // matching `input_content` even when the exact key holds
                // a non-string.
                let found = if matches!(map.get(key), Some(Value::String(_))) {
                    Some(key.to_string())
                } else {
                    map.keys()
                        .find(|name| name.eq_ignore_ascii_case(key))
                        .cloned()
                };
                if let Some(found) = found
                    && matches!(map.get(&found), Some(Value::String(_)))
                    && let Some(Value::String(body)) = map.remove(&found)
                {
                    return Some(body);
                }
            }
            None
        }
        Value::Array(items) if items.len() == 1 => take_input_content(&mut items[0]),
        _ => None,
    }
}

/// The error for a `write` whose arguments were cut off before the body arrived.
///
/// Distinct from [`missing_content_error`] because the fix is different. The
/// model did send a body; it was truncated by the provider's output token
/// limit. Told only "missing field `content`", it resends the identical
/// oversized call — which truncates again, which is the loop the repeat guard
/// eventually has to break.
fn truncated_body_error(file_path: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "Nothing was written to `{file_path}`: this call's arguments were cut off by the output \
         token limit before `content` finished arriving, so no usable body was recovered. Re-send \
         a smaller first chunk, then pass `append: true` on later chunks rather than resending the \
         identical oversized call."
    )
}

/// The error for a `write` cut off before the destination was recoverable.
///
/// When the argument stream truncates, `file_path` is the field most likely to
/// be named second (a long `content` literal usually precedes it), so a
/// salvaged payload frequently survives with a body fragment but no usable
/// destination. The generic "missing field `file_path`" line is wrong there:
/// nothing is missing from a *complete* call — arguments never finished
/// arriving — and the model resends the identical oversized call believing its
/// shape was the problem.
fn truncated_path_error() -> anyhow::Error {
    anyhow::anyhow!(
        "Nothing was written: this call's arguments were cut off by the output token limit \
         before `file_path` and `content` both finished arriving, so the destination is unknown. \
         Re-send the call with `file_path` as the first argument and a smaller first chunk of \
         `content`, then pass `append: true` on later chunks rather than resending the whole \
         file in one call."
    )
}

/// The error for a `write` that named its destination but not its body.
fn missing_content_error(file_path: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "missing field `content` for file `{file_path}`. \
         Provide the file body as `content`, e.g. \
         {{\"file_path\": \"{file_path}\", \"content\": \"...\"}}"
    )
}

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn description(&self) -> &str {
        "Create or overwrite a file. Destructive: replaces entire content. Put `file_path` before `content`. Start large files with complete chunks of at most 2,000 content characters (reduce further after a cutoff), then send later chunks with append=true; do not resend the whole file. Use `edit` for targeted replacements. Write only what solves the problem — no boilerplate or unused scaffolding."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["file_path", "content"],
            "properties": {
                "intent": super::intent_schema_property(),
                "file_path": {
                    "type": "string",
                    "description": "File path."
                },
                "content": {
                    "type": "string",
                    "description": "File content."
                },
                "append": {
                    "type": "boolean",
                    "description": "Append this content exactly to the end of the file instead of replacing it. Use true for every chunk after the first; include a newline when chunks should be separated."
                }
            }
        })
    }

    async fn execute(&self, mut input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Captured before `extract_write_input` normalizes the payload away.
        let salvaged = input_was_truncated(&input);
        let file_path = if salvaged {
            // A salvaged (stream-truncated) payload must not use the
            // single-string fallback: the only surviving string is usually a
            // fragment of `content`, and adopting it as the destination writes
            // to a nonsense path or, worse, fails far away from the real
            // diagnosis. The document/alias key lookups still run, so a
            // payload whose `file_path` finished arriving still resolves.
            super::coerce_text_field(
                &input,
                "write",
                "file_path",
                &[
                    "path",
                    "file",
                    "filename",
                    "file_name",
                    "filePath",
                    "filepath",
                    "file-path",
                    "dest",
                    "destination",
                ],
                false,
                super::PATH_EXAMPLE,
            )
            .map_err(|_| truncated_path_error())?
        } else {
            super::coerce_text_arg(
                &input,
                "write",
                "file_path",
                &[
                    "path",
                    "file",
                    "filename",
                    "file_name",
                    "filePath",
                    "filepath",
                    "file-path",
                    "dest",
                    "destination",
                ],
            )?
        };
        // No single-string fallback here, unlike the path lookup above. `write` takes
        // two text arguments from one payload, so "the only string field is
        // `file_path`" means the body is *missing* — and adopting the path as
        // the content would write a file containing its own path. The path is
        // excluded from the search too, so `{"file_path": "a.rs", "text": "x"}`
        // cannot pick up the wrong one.
        let content = take_input_content(&mut input).ok_or_else(|| {
            if salvaged {
                truncated_body_error(&file_path)
            } else {
                missing_content_error(&file_path)
            }
        })?;
        let options_value = match &input {
            Value::Array(items) if items.len() == 1 => &items[0],
            _ => &input,
        };
        // Deserialize from a reference: cloning the payload to read one
        // boolean copied the entire file body a second time.
        let options: WriteOptions = if options_value.is_object() {
            <WriteOptions as serde::Deserialize>::deserialize(options_value).map_err(|error| {
                anyhow::anyhow!(
                    "write: {error}. {}",
                    super::describe_received_arguments(&input)
                )
            })?
        } else {
            WriteOptions::default()
        };
        let params = WriteInput {
            intent: input
                .get("intent")
                .and_then(Value::as_str)
                .map(str::to_string),
            file_path,
            content,
            append: options.append.unwrap_or(false),
        };

        if salvaged {
            return Err(anyhow::anyhow!(
                "Nothing was written to `{}`: arguments were cut off by the output token limit. \
                 No file or directory was changed. Send file_path first and complete chunks of \
                 at most 2,000 content characters initially; reduce further if needed. \
                 Preserve append mode when retrying a rejected append. After a successful first \
                 chunk, use append=true for subsequent chunks. Never resend an identical oversized call.",
                params.file_path
            ));
        }
        let path = ctx.resolve_path_guarded(Path::new(&params.file_path))?;
        if let Some(parent) = path.parent()
            && !tokio::fs::try_exists(parent).await.unwrap_or(false)
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        // One metadata call answers existence and the diff size check;
        // the previous shape statted the path three times (parent,
        // existence, diff limit) with two of them blocking the worker.
        let existing = tokio::fs::metadata(&path).await.ok();
        let existed = existing.is_some();
        let existing_len = existing
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len());
        // Check if file existed before and read old content for diff.
        //
        // The previous content is only used to render a human-readable diff, and
        // that diff is capped at DIFF_MAX_LINES. Reading a multi-megabyte file
        // into memory purely to throw almost all of it away costs both the
        // allocation and the O(n*m) diff work, so skip the read entirely once
        // the file is past the point where the diff would be truncated anyway.
        // The size is checked from metadata first, so the content is never
        // loaded in the first place.
        let new_content_fits = content_within_diff_size_limit(&params.content);
        let old_content = if !params.append
            && new_content_fits
            && existing_len.is_some_and(|len| len <= DIFF_MAX_INPUT_BYTES as u64)
        {
            match tokio::fs::File::open(&path).await {
                Ok(file) => {
                    let mut snapshot = String::with_capacity(existing_len.unwrap_or(0) as usize);
                    file.take(DIFF_MAX_INPUT_BYTES as u64 + 1)
                        .read_to_string(&mut snapshot)
                        .await
                        .ok()
                        .filter(|&bytes| bytes <= DIFF_MAX_INPUT_BYTES)
                        .map(|_| snapshot)
                }
                Err(_) => None,
            }
        } else {
            None
        };
        // A missing old snapshot is ambiguous: either the file is new, or it is
        // too large to diff. Distinguish them so the output does not claim a
        // large file was "created" when it was only overwritten.
        let diff_skipped = !params.append && existed && old_content.is_none();

        // Append mode makes oversized files recoverable across several tool
        // calls without asking the model to resend or replace earlier chunks.
        if params.append {
            let mut file = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .await
                .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;
            file.write_all(params.content.as_bytes())
                .await
                .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;
            // `tokio::fs::File` may still have a pending buffered write after
            // `write_all` completes. Flush before reporting success so an
            // immediate read (including the next tool call) sees this chunk.
            file.flush()
                .await
                .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;
        } else {
            replace_text_atomically(&path, &params.content)
                .await
                .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;
        }

        let line_count = super::diff_utils::count_lines(&params.content);
        // Skip the diff when it was skipped above, and also when the *new*
        // content alone is too large to diff against nothing.
        let diff = if params.append {
            String::new()
        } else if !new_content_fits {
            format!(
                "(diff skipped: file exceeds the {} KB diff limit; use read to inspect changes)",
                DIFF_MAX_INPUT_BYTES / 1024
            )
        } else if diff_skipped {
            "(diff skipped: previous file content unavailable for diff; use read to inspect changes)"
                .to_string()
        } else if let Some(old) = old_content.as_deref() {
            generate_diff_summary(old, &params.content)
        } else {
            generate_diff_summary("", &params.content)
        };
        let detail = build_file_touch_preview(&diff);

        // Publish file touch event for swarm coordination
        Bus::global().publish(BusEvent::FileTouch(FileTouch {
            session_id: ctx.session_id.clone(),
            path: path.to_path_buf(),
            op: FileOp::Write,
            intent: params
                .intent
                .clone()
                .filter(|value| !value.trim().is_empty()),
            summary: Some(if params.append {
                format!(
                    "appended {} bytes ({} lines)",
                    params.content.len(),
                    line_count
                )
            } else if existed {
                format!("overwrote file ({} lines)", line_count)
            } else {
                format!("created new file ({} lines)", line_count)
            }),
            detail: if params.append {
                Some(format!("appended {} bytes", params.content.len()))
            } else {
                detail
            },
        }));

        // Post-write syntax validation (see syntax_check): warn in the
        // result when the new content does not parse, instead of
        // leaving the breakage for a later build to find. Append mode
        // checks the whole file read back bounded — a chunk alone is
        // not a parseable unit.
        let syntax_suffix = if params.append {
            match tokio::fs::File::open(&path).await {
                Ok(file) => {
                    let mut whole = String::new();
                    match file
                        .take(super::syntax_check::MAX_CHECK_BYTES as u64 + 1)
                        .read_to_string(&mut whole)
                        .await
                    {
                        Ok(bytes) if bytes <= super::syntax_check::MAX_CHECK_BYTES => {
                            super::syntax_check::syntax_warning_after(&path, None, &whole)
                                .unwrap_or_default()
                        }
                        _ => String::new(),
                    }
                }
                Err(_) => String::new(),
            }
        } else {
            super::syntax_check::syntax_warning_after(
                &path,
                old_content.as_deref(),
                &params.content,
            )
            .unwrap_or_default()
        };

        if params.append {
            Ok(ToolOutput::new(format!(
                "Appended {} bytes ({} lines) to {}{}",
                params.content.len(),
                line_count,
                params.file_path,
                syntax_suffix
            ))
            .with_title(path.to_string_lossy())
            .with_saved_file(&path))
        } else if existed {
            Ok(ToolOutput::new(format!(
                "Updated {} ({} lines){}\n{}{}",
                params.file_path,
                line_count,
                if diff.is_empty() { "" } else { ":" },
                diff,
                syntax_suffix
            ))
            .with_title(path.to_string_lossy())
            .with_saved_file(&path))
        } else {
            Ok(ToolOutput::new(format!(
                "Created {} ({} lines):\n{}{}",
                params.file_path, line_count, diff, syntax_suffix
            ))
            .with_title(path.to_string_lossy())
            .with_saved_file(&path))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn truncated_writes_never_mutate_and_complete_chunks_recover_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let context = ToolContext {
            session_id: format!("write-recovery-{}", uuid::Uuid::new_v4()),
            message_id: "test".into(),
            tool_call_id: "test".into(),
            working_dir: Some(dir.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let tool = WriteTool::new();
        for append in [false, true] {
            let input = json!({"file_path":"new/file.txt","content":"partial", "append":append,
                crate::alphacode_message_types::TRUNCATED_INPUT_MARKER:true});
            assert!(tool.execute(input, context.clone()).await.is_err());
            assert!(!dir.path().join("new").exists());
        }
        tool.execute(
            json!({"file_path":"file.txt","content":"first\n"}),
            context.clone(),
        )
        .await
        .unwrap();
        for append in [false, true] {
            let input = json!({"file_path":"file.txt","content":"partial", "append":append,
                crate::alphacode_message_types::TRUNCATED_INPUT_MARKER:true});
            assert!(tool.execute(input, context.clone()).await.is_err());
            assert_eq!(
                std::fs::read_to_string(dir.path().join("file.txt")).unwrap(),
                "first\n"
            );
        }
        tool.execute(
            json!({"file_path":"file.txt","content":"second\n","append":true}),
            context,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("file.txt")).unwrap(),
            "first\nsecond\n"
        );
    }

    /// Recover the body the same way `execute` does, without touching the
    /// filesystem.
    #[test]
    fn take_content_moves_body_with_same_precedence() {
        let mut input = json!({"file_path": "a.rs", "Text": "alias", "content": "primary"});
        assert_eq!(take_input_content(&mut input).as_deref(), Some("primary"));
        assert!(input.get("content").is_none());
        let mut input = json!({"file_path": "a.rs", "BODY": "shouted"});
        assert_eq!(take_input_content(&mut input).as_deref(), Some("shouted"));
        let mut input = json!({"file_path": "a.rs", "content": 42, "text": "fallback"});
        assert_eq!(take_input_content(&mut input).as_deref(), Some("fallback"));
        let mut input = json!([{"content": "wrapped"}]);
        assert_eq!(take_input_content(&mut input).as_deref(), Some("wrapped"));
    }

    fn recovered_content(input: &Value) -> Result<String> {
        input_content(input)
            .map(str::to_owned)
            .ok_or_else(|| missing_content_error("test"))
    }

    #[test]
    fn file_bodies_preserve_whitespace_empty_values_and_large_content() {
        for content in [
            String::new(),
            " \n\t ".into(),
            "    indented\n".into(),
            "x".repeat(40_000),
        ] {
            let input = json!({"file_path":"file.txt","content":content});
            assert_eq!(recovered_content(&input).unwrap(), content);
        }
        assert_eq!(
            recovered_content(&json!({"file_path":"file.txt","CONTENT":"\n"})).unwrap(),
            "\n"
        );
    }

    /// A bodyless `write` must be reported as a missing body, not satisfied
    /// with the destination.
    ///
    /// `coerce_text_arg`'s single-string fallback is right for tools that take
    /// one text argument, but `write` takes two. Given the surviving half of a
    /// truncated payload — exactly one string field, `file_path` — the fallback
    /// handed back `"src/main.rs"` as the *content*, and the tool wrote a file
    /// containing its own path, with a success message.
    #[test]
    fn a_bodyless_write_is_not_given_its_own_path_as_the_body() {
        for input in [
            json!({"file_path": "src/main.rs"}),
            json!({"path": "src/main.rs"}),
            json!({"file_path": "src/main.rs", "intent": "add a helper"}),
        ] {
            assert!(
                recovered_content(&input).is_err(),
                "the path was adopted as the body for {input}"
            );
        }
    }

    /// A body that *is* present must still be found under every accepted
    /// spelling, and never confused with the path sitting next to it.
    #[test]
    fn a_present_body_is_found_under_every_spelling() {
        for key in [
            "content",
            "text",
            "data",
            "body",
            "file_content",
            "contents",
            "new_content",
            "newContent",
        ] {
            let input = json!({"file_path": "src/main.rs", key: "fn main() {}"});
            assert_eq!(
                recovered_content(&input).unwrap(),
                "fn main() {}",
                "body not found under {key}"
            );
        }
        // Two string fields and no recognised body key: still an error, because
        // guessing between them would write one of them.
        assert!(
            recovered_content(&json!({"file_path": "a.rs", "whatever": "x"})).is_err(),
            "an unrecognised field was adopted as the body"
        );
    }

    #[test]
    fn test_generate_diff_summary_single_change() {
        let old = "hello world";
        let new = "hello rust";
        let diff = generate_diff_summary(old, new);

        // Compact format: "1- content" / "1+ content"
        assert!(diff.contains("1- hello world"), "Should show deleted line");
        assert!(diff.contains("1+ hello rust"), "Should show added line");
    }

    #[test]
    fn test_generate_diff_summary_multi_line() {
        let old = "line one\nline two\nline three";
        let new = "line one\nchanged two\nline three";
        let diff = generate_diff_summary(old, new);

        assert!(diff.contains("2- line two"), "Should show deleted line");
        assert!(diff.contains("2+ changed two"), "Should show added line");
        // Equal lines should not appear
        assert!(
            !diff.contains("line one"),
            "Should not show unchanged lines"
        );
    }

    #[test]
    fn test_generate_diff_summary_new_file() {
        let old = "";
        let new = "line one\nline two\nline three";
        let diff = generate_diff_summary(old, new);

        assert!(diff.contains("1+ line one"), "Should show line 1 added");
        assert!(diff.contains("2+ line two"), "Should show line 2 added");
        assert!(diff.contains("3+ line three"), "Should show line 3 added");
    }

    #[test]
    fn test_generate_diff_summary_truncation() {
        // Create old and new with more than 20 changed lines
        let old = (1..=25)
            .map(|i| format!("old line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let new = (1..=25)
            .map(|i| format!("new line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = generate_diff_summary(&old, &new);

        assert!(diff.contains("..."), "Should truncate after 20 lines");
    }

    #[test]
    fn test_generate_diff_summary_line_number_format() {
        let old = "old";
        let new = "new";
        let diff = generate_diff_summary(old, new);

        // Compact format: no padding
        assert!(
            diff.contains("1- old"),
            "Should have line number directly before minus"
        );
        assert!(
            diff.contains("1+ new"),
            "Should have line number directly before plus"
        );
    }

    #[test]
    fn test_generate_diff_summary_empty_result() {
        let old = "same content";
        let new = "same content";
        let diff = generate_diff_summary(old, new);

        assert!(diff.is_empty(), "No changes should produce empty diff");
    }

    // ── Input recovery ─────────────────────────────────────────────────────
    //
    // Every one of these used to fail with a bare "missing field `file_path`"
    // or "missing field `content`", which the model then retried byte-for-byte
    // until the repeat guard blocked the call.

    #[test]
    fn recovers_the_path_from_the_shapes_models_emit() {
        let path_of = |input: &Value| {
            crate::alphacode_app_core::tool::coerce_text_arg(
                input,
                "write",
                "file_path",
                &[
                    "path",
                    "file",
                    "filename",
                    "file_name",
                    "filePath",
                    "filepath",
                    "file-path",
                    "dest",
                    "destination",
                ],
            )
        };
        // Documented key.
        assert_eq!(
            path_of(&json!({"file_path": "a.rs", "content": "x"})).unwrap(),
            "a.rs"
        );
        // Path aliases.
        for key in [
            "path",
            "file",
            "filename",
            "file_name",
            "filePath",
            "filepath",
            "file-path",
            "dest",
            "destination",
        ] {
            assert_eq!(
                path_of(&json!({ key: "a.rs", "content": "x" })).unwrap(),
                "a.rs",
                "path alias {key} rejected"
            );
        }
        // A bare string is a path, not a body: a bare string cannot carry
        // content, and inventing one here would be the worst possible guess.
        assert_eq!(path_of(&json!("a.rs")).unwrap(), "a.rs");
        assert_eq!(path_of(&json!([{"file_path": "a.rs"}])).unwrap(), "a.rs");
        // And a payload with nothing path-shaped is an error that names what
        // arrived.
        assert!(path_of(&json!({"depth": 3})).is_err());
    }

    #[test]
    fn a_missing_content_field_names_the_file() {
        let err = missing_content_error("src/main.rs").to_string();
        assert!(err.contains("missing field `content`"), "{err}");
        // Naming the destination is what lets the model fix the call without
        // re-reading the file list.
        assert!(err.contains("src/main.rs"), "{err}");
    }

    /// Writing an empty file is a legitimate request, so a present-but-empty
    /// `content` must not be reported as missing.
    #[test]
    fn an_explicitly_empty_content_field_is_valid() {
        assert!(input_content(&json!({"file_path": "a.rs"})).is_none());
        assert!(input_content(&json!({"file_path": "a.rs", "content": ""})).is_some());
        assert!(input_content(&json!({"file_path": "a.rs", "text": ""})).is_some());
    }

    /// The truncation marker is what lets `write` tell a salvaged call from a
    /// complete one. A well-formed payload must never carry it, or every
    /// subsequent write to an existing file would be refused.
    #[test]
    fn a_complete_payload_is_not_marked_as_truncated() {
        assert!(!input_was_truncated(&json!({
            "file_path": "a.rs", "content": "x"
        })));
        assert!(input_was_truncated(&json!({
            "file_path": "a.rs",
            "content": "prefix",
            crate::alphacode_message_types::TRUNCATED_INPUT_MARKER: true
        })));
        // A marker that is present but false is not a truncation.
        assert!(!input_was_truncated(&json!({
            "file_path": "a.rs",
            crate::alphacode_message_types::TRUNCATED_INPUT_MARKER: false
        })));
    }

    /// The truncated-stream shape end to end: the path survives, the body does
    /// not, the call is refused rather than satisfied with the path, and
    /// nothing is written.
    ///
    /// This is the combination the two fixes exist for. Recovering the path is
    /// what lets the error name the file, and refusing the missing body is what
    /// stops `{"file_path": "a.rs"}` from becoming a file containing `"a.rs"`.
    #[test]
    fn a_truncated_payload_reports_the_file_it_could_not_finish_writing() {
        let recovered = crate::alphacode_message_types::ToolCall::parse_streamed_input_to_object(
            r#"{"file_path": "src/lib.rs", "content": "pub fn truncated"#,
        );
        assert!(input_was_truncated(&recovered), "marker not stamped");
        // The path is recoverable, which is what makes the error actionable.
        let path = super::super::coerce_text_arg(&recovered, "write", "file_path", &["path"])
            .expect("the surviving path is recovered");
        assert_eq!(path, "src/lib.rs");
        // The body is not, and the raw coercion must fail rather than fall back
        // to the only string in the payload.
        assert!(
            recovered_content(&recovered).is_err(),
            "the path was adopted as the body"
        );
        // The error the caller surfaces names the file and says the arguments
        // were cut off, so the model does not resend the identical call.
        let err = truncated_body_error(&path).to_string();
        assert!(
            err.contains("src/lib.rs"),
            "the error does not name the file: {err}"
        );
        assert!(err.contains("cut off"), "the error does not say why: {err}");
        // And the internal marker is never shown to the model as one of its own
        // keys, which would invite it to start supplying it.
        let described = super::super::describe_received_arguments(&recovered);
        assert!(
            !described.contains(crate::alphacode_message_types::TRUNCATED_INPUT_MARKER),
            "the truncation marker leaked into the error: {described}"
        );
    }
}
