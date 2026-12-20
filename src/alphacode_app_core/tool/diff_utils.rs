//! Shared diff rendering and file-touch preview utilities for file-editing tools.
//!
//! These helpers were previously duplicated across `write`, `edit`, `multiedit`,
//! `patch`, and `apply_patch`.  Centralising them cuts ~200 lines of boilerplate
//! and ensures consistent formatting.

use similar::{ChangeTag, TextDiff};

/// Maximum text file size loaded by edit and multiedit. These tools need the
/// full document in memory to match and atomically replace text.
pub const MAX_EDIT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Read an editable UTF-8 file without allowing a concurrently growing file
/// to bypass the metadata-based size limit.
pub(super) async fn read_editable_text(path: &std::path::Path) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt as _;

    let metadata = tokio::fs::metadata(path).await?;
    if metadata.len() > MAX_EDIT_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "editable files are limited to {} MiB",
                MAX_EDIT_FILE_BYTES / (1024 * 1024)
            ),
        ));
    }
    let file = tokio::fs::File::open(path).await?;
    let mut content = String::new();
    let bytes_read = file
        .take(MAX_EDIT_FILE_BYTES.saturating_add(1))
        .read_to_string(&mut content)
        .await?;
    if bytes_read as u64 > MAX_EDIT_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "editable files are limited to {} MiB",
                MAX_EDIT_FILE_BYTES / (1024 * 1024)
            ),
        ));
    }
    Ok(content)
}

fn file_matches_snapshot(path: &std::path::Path, expected: &[u8]) -> std::io::Result<bool> {
    use std::io::Read as _;

    let metadata = std::fs::metadata(path)?;
    if metadata.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut actual = Vec::with_capacity(expected.len());
    std::fs::File::open(path)?
        .take(expected.len().saturating_add(1) as u64)
        .read_to_end(&mut actual)?;
    Ok(actual == expected)
}

/// Stable identity for patch preflight checks. Windows filesystems normally
/// treat path components as case-insensitive, even when the destination does
/// not exist yet and cannot be canonicalized by the filesystem.
pub(super) fn path_identity(path: &std::path::Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// Replace a complete text file without exposing a truncated intermediate
/// version if writing fails. The temporary file stays beside the destination
/// so the final rename is atomic on the same filesystem.
pub(super) async fn write_text_atomically(
    path: &std::path::Path,
    expected_content: &str,
    content: &str,
) -> std::io::Result<()> {
    replace_text_atomically_inner(path, Some(expected_content), content, false).await
}

/// Atomically replace or create a complete text file when overwrite is the
/// requested operation and no optimistic snapshot is available.
pub(super) async fn replace_text_atomically(
    path: &std::path::Path,
    content: &str,
) -> std::io::Result<()> {
    replace_text_atomically_inner(path, None, content, false).await
}

/// Atomically create a complete text file only when the destination does not
/// exist. The no-clobber publish keeps concurrent creators from overwriting
/// one another.
pub(super) async fn create_text_atomically(
    path: &std::path::Path,
    content: &str,
) -> std::io::Result<()> {
    replace_text_atomically_inner(path, None, content, true).await
}

/// Remove a file only if it still contains the snapshot the caller reviewed.
/// This prevents a delayed patch/delete from silently removing a newer edit.
pub(super) async fn remove_file_if_matches(
    path: &std::path::Path,
    expected_content: &str,
) -> std::io::Result<()> {
    let path = path.to_path_buf();
    let expected_content = expected_content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || {
        if !file_matches_snapshot(&path, &expected_content)? {
            return Err(std::io::Error::other(
                "file changed while the patch was being prepared; read the latest version and reapply the patch",
            ));
        }
        std::fs::remove_file(path)
    })
    .await
    .map_err(std::io::Error::other)?
}

async fn replace_text_atomically_inner(
    path: &std::path::Path,
    expected_content: Option<&str>,
    content: &str,
    create_new: bool,
) -> std::io::Result<()> {
    let path = path.to_path_buf();
    let expected_content = expected_content.map(|content| content.as_bytes().to_vec());
    let content = content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;

        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "file path has no parent")
        })?;
        let permissions = match std::fs::metadata(&path) {
            Ok(metadata) => Some(metadata.permissions()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        #[allow(unused_mut)]
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        if permissions.is_none() {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o666));
        }
        let mut temporary = builder.tempfile_in(parent)?;
        temporary.write_all(&content)?;
        temporary.as_file().sync_all()?;
        if let Some(permissions) = permissions {
            temporary.as_file().set_permissions(permissions)?;
        }
        if let Some(expected_content) = expected_content
            && !file_matches_snapshot(&path, &expected_content)?
        {
            return Err(std::io::Error::other(
                "file changed while the edit was being prepared; read the latest version and reapply the change",
            ));
        }
        if create_new {
            temporary
                .persist_noclobber(&path)
                .map_err(|error| error.error)?;
        } else {
            temporary.persist(&path).map_err(|error| error.error)?;
        }
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Maximum number of diff lines returned by [`generate_diff_summary`].
pub const DIFF_MAX_LINES: usize = 30;

/// Maximum size, in bytes, of content [`generate_diff_summary`] will be asked
/// to diff.
///
/// The rendered diff is capped at [`DIFF_MAX_LINES`] lines, so past a certain
/// input size the output is a truncated "everything changed" summary either way.
/// The real cost is upstream: `similar` builds its line index over the whole
/// input, and callers such as the `write` tool must first hold the old content
/// in memory to diff against. That work is proportional to input size and is
/// pure overhead once the rendered output cannot grow. 1 MiB is far larger
/// than any file whose diff is meaningfully shown, and small enough that the
/// worst case stays a bounded allocation.
pub const DIFF_MAX_INPUT_BYTES: usize = 1024 * 1024;

/// Whether an on-disk file is small enough that loading it for a diff is
/// worthwhile. Checks metadata so the content is never read just to measure it.
pub async fn file_within_diff_size_limit(path: &std::path::Path) -> bool {
    match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata.is_file() && metadata.len() <= DIFF_MAX_INPUT_BYTES as u64,
        // If the size cannot be determined, do not read the file: the fallback
        // (no diff) is strictly safer than an unbounded allocation.
        Err(_) => false,
    }
}

/// Whether in-memory content is small enough to diff.
pub fn content_within_diff_size_limit(content: &str) -> bool {
    content.len() <= DIFF_MAX_INPUT_BYTES
}

/// Render a whole-file diff when both snapshots fit the bounded diff budget.
/// Large files still get a useful success result without paying an unbounded
/// diff cost just to show a preview.
pub fn generate_diff_summary_bounded(old: &str, new: &str) -> String {
    if content_within_diff_size_limit(old) && content_within_diff_size_limit(new) {
        generate_diff_summary(old, new)
    } else {
        format!(
            "(diff skipped: file exceeds the {} KB diff limit; use read to inspect changes)",
            DIFF_MAX_INPUT_BYTES / 1024
        )
    }
}

/// Line-numbered counterpart of [`generate_diff_summary_bounded`].
pub fn generate_diff_with_start_bounded(old: &str, new: &str, start_line: usize) -> String {
    if content_within_diff_size_limit(old) && content_within_diff_size_limit(new) {
        generate_diff_with_start(old, new, start_line)
    } else {
        format!(
            "(diff skipped: file exceeds the {} KB diff limit; use read to inspect changes)",
            DIFF_MAX_INPUT_BYTES / 1024
        )
    }
}

const TOUCH_PREVIEW_MAX_LINES: usize = 6;
const TOUCH_PREVIEW_MAX_BYTES: usize = 240;

/// Generate a compact, human-readable diff: `42- old` / `42+ new`.
///
/// At most [`DIFF_MAX_LINES`] non-empty change lines are included; the output
/// is truncated with `...` when the limit is reached.
pub fn generate_diff_summary(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let diff = TextDiff::from_lines(old, new);
    let mut output = String::new();
    let mut lines_shown = 0usize;

    let mut old_line = 1usize;
    let mut new_line = 1usize;

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Equal => {
                old_line += 1;
                new_line += 1;
                continue;
            }
            ChangeTag::Delete => {
                let content = change.value().trim();
                old_line += 1;
                if content.is_empty() {
                    continue;
                }
                if lines_shown >= DIFF_MAX_LINES {
                    output.push_str("...\n");
                    break;
                }
                let _ =
                    std::fmt::write(&mut output, format_args!("{}- {}\n", old_line - 1, content));
                lines_shown += 1;
            }
            ChangeTag::Insert => {
                let content = change.value().trim();
                new_line += 1;
                if content.is_empty() {
                    continue;
                }
                if lines_shown >= DIFF_MAX_LINES {
                    output.push_str("...\n");
                    break;
                }
                let _ =
                    std::fmt::write(&mut output, format_args!("{}+ {}\n", new_line - 1, content));
                lines_shown += 1;
            }
        }
    }

    output.trim_end().to_string()
}

/// Generate a compact diff with line numbers starting at `start_line`.
///
/// This variant is used by `edit` and `patch` where the diff should show the
/// line numbers as they appear in the file rather than from line 1.
pub fn generate_diff_with_start(old: &str, new: &str, start_line: usize) -> String {
    if old == new {
        return String::new();
    }
    let diff = TextDiff::from_lines(old, new);
    let mut output = String::new();
    let mut line_count = 0usize;

    let mut old_line = start_line;
    let mut new_line = start_line;

    for change in diff.iter_all_changes() {
        if line_count >= DIFF_MAX_LINES {
            output.push_str("... (diff truncated)\n");
            break;
        }

        let content = change.value().trim_end_matches('\n');
        let (prefix, line_num) = match change.tag() {
            ChangeTag::Delete => {
                let num = old_line;
                old_line += 1;
                if content.trim().is_empty() {
                    continue;
                }
                ("-", num)
            }
            ChangeTag::Insert => {
                let num = new_line;
                new_line += 1;
                if content.trim().is_empty() {
                    continue;
                }
                ("+", num)
            }
            ChangeTag::Equal => {
                old_line += 1;
                new_line += 1;
                continue;
            }
        };

        let _ = std::fmt::write(
            &mut output,
            format_args!("{}{} {}\n", line_num, prefix, content),
        );
        line_count += 1;
    }

    output.trim_end().to_string()
}

/// Build a short preview of a diff string for the `FileTouch` event bus.
///
/// Returns `None` when the diff is empty.
pub fn build_file_touch_preview(diff: &str) -> Option<String> {
    let trimmed = diff.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut lines = trimmed.lines();
    let mut preview = lines
        .by_ref()
        .take(TOUCH_PREVIEW_MAX_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let mut truncated = lines.next().is_some();

    if preview.len() > TOUCH_PREVIEW_MAX_BYTES {
        preview = crate::util::truncate_str(&preview, TOUCH_PREVIEW_MAX_BYTES)
            .trim_end()
            .to_string();
        truncated = true;
    }

    if truncated {
        preview.push_str("\n…");
    }

    Some(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_summary_single_change() {
        let diff = generate_diff_summary("hello world", "hello rust");
        assert!(diff.contains("1- hello world"));
        assert!(diff.contains("1+ hello rust"));
    }

    #[test]
    fn diff_summary_multi_line() {
        let old = "line one\nline two\nline three";
        let new = "line one\nchanged two\nline three";
        let diff = generate_diff_summary(old, new);
        assert!(diff.contains("2- line two"));
        assert!(diff.contains("2+ changed two"));
        assert!(!diff.contains("line one"), "equal lines should be omitted");
    }

    #[test]
    fn diff_summary_new_file() {
        let diff = generate_diff_summary("", "a\nb\nc");
        assert!(diff.contains("1+ a"));
        assert!(diff.contains("2+ b"));
        assert!(diff.contains("3+ c"));
    }

    #[test]
    fn diff_summary_truncation() {
        let old = (1..=35)
            .map(|i| format!("old {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let new = (1..=35)
            .map(|i| format!("new {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = generate_diff_summary(&old, &new);
        assert!(diff.contains("..."));
    }

    #[test]
    fn diff_summary_empty_when_equal() {
        assert!(generate_diff_summary("same", "same").is_empty());
    }

    #[test]
    fn diff_with_start_correct_offsets() {
        let diff = generate_diff_with_start("old", "new", 42);
        assert!(diff.contains("42- old"));
        assert!(diff.contains("42+ new"));
    }

    #[test]
    fn touch_preview_none_for_empty() {
        assert!(build_file_touch_preview("").is_none());
        assert!(build_file_touch_preview("  \n  ").is_none());
    }

    #[test]
    fn touch_preview_short_diff() {
        let preview = build_file_touch_preview("1+ added line\n2+ another").unwrap();
        assert!(preview.contains("1+ added line"));
        assert!(!preview.contains("…"));
    }

    #[test]
    fn touch_preview_long_diff_truncated() {
        let long = (0..20)
            .map(|i| format!("{}+ line {}", i, i))
            .collect::<Vec<_>>()
            .join("\n");
        let preview = build_file_touch_preview(&long).unwrap();
        assert!(preview.contains("…"));
    }
}

#[cfg(test)]
mod diff_size_limit_tests {
    use super::*;

    #[test]
    fn content_within_limit_accepts_small_and_rejects_large() {
        assert!(content_within_diff_size_limit("small"));
        let at_limit = "a".repeat(DIFF_MAX_INPUT_BYTES);
        assert!(content_within_diff_size_limit(&at_limit));
        let over_limit = "a".repeat(DIFF_MAX_INPUT_BYTES + 1);
        assert!(!content_within_diff_size_limit(&over_limit));
    }

    /// The point of the cap: a file past the limit must be rejected on metadata
    /// alone, so its content is never read into memory.
    #[tokio::test]
    async fn oversized_file_is_rejected_without_reading() {
        let dir = std::env::temp_dir().join("ac_diff_limit_test");
        tokio::fs::create_dir_all(&dir).await.expect("create dir");
        let path = dir.join("big.txt");
        tokio::fs::write(&path, vec![b'x'; DIFF_MAX_INPUT_BYTES + 1])
            .await
            .expect("write file");

        assert!(!file_within_diff_size_limit(&path).await);

        // A file that does not exist must also fail closed rather than reading.
        assert!(!file_within_diff_size_limit(&dir.join("missing.txt")).await);

        tokio::fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn small_file_is_within_limit() {
        let dir = std::env::temp_dir().join("ac_diff_limit_ok_test");
        tokio::fs::create_dir_all(&dir).await.expect("create dir");
        let path = dir.join("small.txt");
        tokio::fs::write(&path, b"hello").await.expect("write file");

        assert!(file_within_diff_size_limit(&path).await);

        tokio::fs::remove_dir_all(&dir).await.ok();
    }
}
