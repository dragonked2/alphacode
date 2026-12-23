use super::diff_utils::{
    build_file_touch_preview, generate_diff_summary_bounded, read_editable_text,
    write_text_atomically,
};
use super::edit::{
    Located, count_overlapping_matches, locate_edit_region, normalize_replacement_line_endings,
};
use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, FileOp, FileTouch};
use crate::alphacode_tool_core::io_error_with_path;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
use super::diff_utils::generate_diff_summary;

pub struct MultiEditTool;

const MAX_EDIT_OPERATIONS: usize = 100;
const MAX_EDIT_TEXT_BYTES: usize = 4 * 1024 * 1024;

impl MultiEditTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct MultiEditInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(
        alias = "path",
        alias = "file",
        alias = "filename",
        alias = "file_name",
        alias = "filePath"
    )]
    file_path: String,
    #[serde(alias = "operations")]
    edits: Vec<EditOperation>,
}

#[derive(Deserialize)]
struct EditOperation {
    #[serde(
        alias = "old",
        alias = "old_str",
        alias = "search",
        alias = "find",
        alias = "oldString"
    )]
    old_string: String,
    #[serde(
        alias = "new",
        alias = "new_str",
        alias = "replacement",
        alias = "replace",
        alias = "newString"
    )]
    new_string: String,
    #[serde(
        default,
        alias = "replaceAll",
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    replace_all: bool,
}

#[async_trait]
impl Tool for MultiEditTool {
    fn name(&self) -> &str {
        "multiedit"
    }

    fn description(&self) -> &str {
        "Apply multiple edits to one file atomically in one call. Read the file first. Each old_string must be non-empty and uniquely identify its target unless replace_all is true. Edits run in order, so later edits see earlier results. If any edit fails, nothing is written."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["file_path", "edits"],
            "properties": {
                "intent": super::intent_schema_property(),
                "file_path": {
                    "type": "string",
                    "description": "Path to an existing UTF-8 text file (maximum 64 MiB). Aliases: path, file, filename."
                },
                "edits": {
                    "type": "array",
                    "description": "Apply 1 to 100 edits sequentially. Combined old_string and new_string text is limited to 4 MiB; target files are limited to 64 MiB.",
                    "items": {
                        "type": "object",
                        "required": ["old_string", "new_string"],
                        "properties": {
                            "old_string": {
                                "type": "string",
                                "description": "The text to find and replace"
                            },
                            "new_string": {
                                "type": "string",
                                "description": "The replacement text"
                            },
                            "replace_all": {
                                "type": "boolean",
                                "description": "Replace all occurrences (default: false)"
                            }
                        }
                    },
                    "minItems": 1,
                    "maxItems": 100
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: MultiEditInput = MultiEditInput::deserialize(&input).map_err(|error| {
            anyhow::anyhow!(
                "multiedit: {error}. {}",
                super::describe_received_arguments(&input)
            )
        })?;

        if params.edits.is_empty() {
            return Err(anyhow::anyhow!(
                "multiedit requires at least one edit operation"
            ));
        }
        anyhow::ensure!(
            params.edits.len() <= MAX_EDIT_OPERATIONS,
            "multiedit accepts at most {MAX_EDIT_OPERATIONS} operations"
        );
        let edit_text_bytes = params.edits.iter().fold(0usize, |total, edit| {
            total
                .saturating_add(edit.old_string.len())
                .saturating_add(edit.new_string.len())
        });
        anyhow::ensure!(
            edit_text_bytes <= MAX_EDIT_TEXT_BYTES,
            "multiedit old_string and new_string values exceed the {} MiB total limit",
            MAX_EDIT_TEXT_BYTES / (1024 * 1024)
        );

        let path = ctx.resolve_path_guarded(Path::new(&params.file_path))?;

        if !path.exists() {
            return Err(anyhow::anyhow!(
                "File not found: {}",
                ctx.path_diagnostic(Path::new(&params.file_path), &path)
            ));
        }

        let original_content = read_editable_text(&path)
            .await
            .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;
        let mut content = original_content.clone();
        let mut applied = Vec::new();
        let mut failed = Vec::new();

        for (i, edit) in params.edits.iter().enumerate() {
            if edit.old_string.is_empty() {
                failed.push(format!("Edit {}: old_string must not be empty", i + 1));
                continue;
            }
            if edit.old_string == edit.new_string {
                failed.push(format!("Edit {}: old_string equals new_string", i + 1));
                continue;
            }

            let located = locate_edit_region(&content, &edit.old_string);
            let match_text = match located {
                Located::Exact(actual) | Located::Repaired { actual, .. } => actual,
                Located::Missing => {
                    failed.push(format!(
                        "Edit {}: old_string not found (including safe indentation matching)",
                        i + 1
                    ));
                    continue;
                }
                Located::Ambiguous => {
                    failed.push(format!(
                        "Edit {}: old_string matches multiple regions after indentation repair; add surrounding context",
                        i + 1
                    ));
                    continue;
                }
            };
            // The overlapping count only guards the single-occurrence
            // case. With replace_all the non-overlapping count is the
            // reported number; without it the guard proves exactly one.
            // Either way one of the two full-file scans is saved per edit.
            let occurrences = if edit.replace_all {
                content.matches(&match_text).count()
            } else {
                let possible_matches = count_overlapping_matches(&content, &match_text);
                if possible_matches == 0 {
                    failed.push(format!("Edit {}: old_string not found", i + 1));
                    continue;
                }
                if possible_matches > 1 {
                    failed.push(format!(
                        "Edit {}: found {} occurrences, use replace_all or be more specific",
                        i + 1,
                        possible_matches
                    ));
                    continue;
                }
                1
            };

            // Apply the edit
            if match_text == edit.new_string {
                failed.push(format!(
                    "Edit {}: replacement would leave the matched text unchanged",
                    i + 1
                ));
                continue;
            }
            let replacement = normalize_replacement_line_endings(&content, &edit.new_string);
            if match_text == replacement {
                failed.push(format!(
                    "Edit {}: replacement is identical after preserving file line endings",
                    i + 1
                ));
                continue;
            }
            if edit.replace_all {
                content = content.replace(&match_text, &replacement);
                applied.push(format!(
                    "Edit {}: replaced {} occurrences",
                    i + 1,
                    occurrences
                ));
            } else {
                // Splice in place: `replacen` allocated a fresh copy of
                // the whole file for every edit in the batch, so 100
                // edits on a 10 MiB file copied ~1 GiB. The working
                // buffer only moves the tail after the match.
                if let Some(pos) = content.find(&match_text) {
                    content.replace_range(pos..pos + match_text.len(), &replacement);
                }
                applied.push(format!("Edit {}: replaced 1 occurrence", i + 1));
            }
        }

        // Atomicity: if any edit fails, fail the whole batch WITHOUT writing.
        // Previously this wrote partial results while advertising "whole batch fails".
        if !failed.is_empty() {
            let mut output = format!(
                "Multiedit aborted: {} applied, {} failed — no changes written to {}\n\n",
                applied.len(),
                failed.len(),
                params.file_path
            );
            if !applied.is_empty() {
                output.push_str("Would-have-applied (discarded):\n");
                for msg in &applied {
                    output.push_str(&format!("  ✓ {}\n", msg));
                }
            }
            output.push_str("\nFailed:\n");
            for msg in &failed {
                output.push_str(&format!("  ✗ {}\n", msg));
            }
            output.push_str(
                "\nFix the failed edits (use replace_all or more specific old_string) and retry.",
            );
            return Err(anyhow::anyhow!(output));
        }

        if content == original_content {
            return Ok(ToolOutput::new(format!(
                "No file changes were produced by the {} edit operation(s); {} was left untouched.",
                applied.len(),
                params.file_path
            ))
            .with_title(params.file_path.clone())
            .with_metadata(json!({
                "tool": "multiedit",
                "path": params.file_path,
                "applied": applied.len(),
                "failed": 0,
                "atomic": true,
                "changed": false,
            })));
        }

        // Write the result (all edits validated). Concurrent-edit
        // protection is the snapshot check inside `write_text_atomically`
        // immediately before the rename; re-reading the whole file here
        // first was a second, strictly weaker full read.
        write_text_atomically(&path, &original_content, &content)
            .await
            .map_err(|e| io_error_with_path(&ctx, Path::new(&params.file_path), &path, e))?;

        // Format output (all succeeded — failed is empty by construction above)
        let mut output = format!("Edited {}\n\n", params.file_path);

        if !applied.is_empty() {
            output.push_str("Applied:\n");
            for msg in &applied {
                output.push_str(&format!("  ✓ {}\n", msg));
            }
        }

        output.push_str(&format!(
            "\nTotal: {} applied, 0 failed (atomic)\n",
            applied.len(),
        ));

        // Generate diff summary
        let diff = if !applied.is_empty() {
            output.push_str("\nDiff:\n");
            let diff = generate_diff_summary_bounded(&original_content, &content);
            output.push_str(&diff);
            diff
        } else {
            String::new()
        };

        if !applied.is_empty() {
            Bus::global().publish(BusEvent::FileTouch(FileTouch {
                session_id: ctx.session_id.clone(),
                path: path.to_path_buf(),
                op: FileOp::Edit,
                intent: params.intent.filter(|value| !value.trim().is_empty()),
                summary: Some(format!(
                    "applied {} edit operations atomically",
                    applied.len()
                )),
                detail: build_file_touch_preview(&diff),
            }));
        }

        let metadata = json!({
            "tool": "multiedit",
            "path": params.file_path,
            "applied": applied.len(),
            "failed": 0,
            "atomic": true,
        });
        Ok(ToolOutput::new(output)
            .with_title(params.file_path.clone())
            .with_metadata(metadata))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn test_generate_diff_summary_multiple_edits() {
        let old = "line 1\nline 2\nline 3\nline 4\nline 5";
        let new = "line 1\nmodified 2\nline 3\nmodified 4\nline 5";
        let diff = generate_diff_summary(old, new);

        // Should show both changed lines with correct line numbers
        assert!(diff.contains("2- line 2"), "Should show line 2 deleted");
        assert!(diff.contains("2+ modified 2"), "Should show line 2 added");
        assert!(diff.contains("4- line 4"), "Should show line 4 deleted");
        assert!(diff.contains("4+ modified 4"), "Should show line 4 added");
    }

    #[test]
    fn test_generate_diff_summary_truncation() {
        // Create old and new with more than 30 changed lines
        let old = (1..=35)
            .map(|i| format!("old line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let new = (1..=35)
            .map(|i| format!("new line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = generate_diff_summary(&old, &new);

        assert!(diff.contains("..."), "Should truncate after 30 lines");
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
}
