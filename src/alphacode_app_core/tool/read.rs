#![cfg_attr(test, allow(clippy::items_after_test_module))]

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, FileOp, FileTouch};
use crate::alphacode_terminal_image::{ImageDisplayParams, ImageProtocol, display_image};
use anyhow::{Context, Result};
use async_trait::async_trait;

use serde_json::{Value, json};
use std::io::Read;
use std::path::Path;
use tokio::io::AsyncBufReadExt as _;

/// Maximum number of files one multi-path `read` call may return (N-8).
const MAX_MULTI_READ_PATHS: usize = 20;

const DEFAULT_LIMIT: usize = 5000;
// Leave room for labels and continuation hints inside the registry ceiling.
// A byte budget also bounds memory for non-ASCII and very long prompts.
const TEXT_PAGE_BYTES: usize = super::MAX_TOOL_OUTPUT_CHARS - 2_000;
/// Aggregate text allowance added per path in a multi-path read. The
/// aggregate used to be one flat page shared by up to 20 paths
/// (~1.4k each), while the same files read as native parallel calls
/// keep 16 x 30k = 480k chars. Scaling with count restores breadth;
/// the cap is half the native-parallel ceiling, matching `batch`, so
/// one multi-read result still cannot dominate the working set.
const MULTI_READ_BYTES_PER_PATH: usize = 14_000;
const MULTI_READ_AGGREGATE_BYTES_CAP: usize = 240_000;

/// Total text budget for a multi-path read of `count` paths: never
/// below one flat page (small reads keep today's behaviour), scaling
/// per path, capped at half the native-parallel ceiling.
fn multi_read_aggregate_bytes(count: usize) -> usize {
    TEXT_PAGE_BYTES
        .max(count.saturating_mul(MULTI_READ_BYTES_PER_PATH))
        .min(MULTI_READ_AGGREGATE_BYTES_CAP)
}
const MULTI_READ_WIDTH: usize = 4;
const LARGE_FILE_BUFFER: usize = 64 * 1024;
const MAX_LINE_LEN: usize = 2000;
const BINARY_DETECT_SIZE: usize = 8192;
const MAX_IMAGE_READ_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PDF_READ_BYTES: u64 = 100 * 1024 * 1024;
const MAX_OFFICE_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_OFFICE_XML_BYTES: u64 = 16 * 1024 * 1024;
const MAX_OFFICE_ARCHIVE_ENTRIES: usize = 4096;
const MAX_OFFICE_OUTPUT_BYTES: usize = TEXT_PAGE_BYTES;
const MAX_CHAT_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CHAT_ARCHIVE_EXPANDED_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CHAT_ARCHIVE_ENTRIES: usize = 128;
#[cfg(feature = "pdf")]
const MAX_PDF_OUTPUT_CHARS: usize = 100_000;

pub struct ReadTool;

impl ReadTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug)]
struct ReadInput {
    file_path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
    offset: Option<usize>,
    limit: Option<usize>,
}

impl ReadInput {
    /// Read the range fields, accepting a numeric string.
    ///
    /// The `deserialize_with` coercers these used to carry handled
    /// `"timeout": "30"`-style input; they are kept for the same reason, since
    /// providers that stringify tool arguments are common.
    fn optional_index(input: &Value, key: &str) -> Option<usize> {
        let value = input.get(key)?;
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
    }

    fn from_value(input: &Value) -> Result<Self> {
        let file_path = super::coerce_text_arg(
            input,
            "read",
            "file_path",
            &[
                "path",
                "file",
                "filename",
                "file_name",
                "filePath",
                "filepath",
                "target",
            ],
        )?;
        Ok(Self {
            file_path,
            start_line: Self::optional_index(input, "start_line"),
            end_line: Self::optional_index(input, "end_line"),
            offset: Self::optional_index(input, "offset"),
            limit: Self::optional_index(input, "limit"),
        })
    }
}

/// Extract the multi-path list from a `read` call, when present (N-8).
/// Returns `None` for the normal single-path call: no `paths` key, a
/// non-array value, or an array with no usable (non-empty string) entry.
fn multi_read_paths(input: &Value) -> Option<Vec<String>> {
    let entries = input.get("paths")?.as_array()?;
    let paths: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.as_str())
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect();
    if paths.is_empty() { None } else { Some(paths) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadRangeStyle {
    OffsetLimit,
    StartEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NormalizedReadRange {
    offset: usize,
    limit: usize,
    style: ReadRangeStyle,
}

impl NormalizedReadRange {
    fn next_offset(self) -> usize {
        self.offset.saturating_add(self.limit)
    }

    // Test-only: production continuation hints use the actual returned end
    // (`end.saturating_add(1)`), which differs from the requested range when
    // a page is clipped by the byte budget before the window fills.
    #[cfg(test)]
    fn next_start_line(self) -> usize {
        // 1-based counterpart of `next_offset` (start_line = offset + 1),
        // saturating at the same ceiling so extreme ranges stay consistent.
        self.next_offset().saturating_add(1)
    }
}

fn normalize_read_range(params: &ReadInput) -> Result<NormalizedReadRange> {
    let has_start_end = params.start_line.is_some() || params.end_line.is_some();
    let has_mixed_offset = match (params.start_line, params.end_line, params.offset) {
        (Some(start_line), _, Some(offset)) => {
            if start_line == 0 {
                true
            } else {
                offset.checked_add(1) != Some(start_line)
            }
        }
        (None, Some(_), Some(offset)) => offset != 0,
        _ => params.offset.is_some(),
    };

    if has_start_end && has_mixed_offset {
        return Err(anyhow::anyhow!(
            "Conflicting read range: start_line/end_line are 1-based and offset is 0-based. Received start_line={:?}, end_line={:?}, offset={:?}. Use one coordinate style only: start_line with optional end_line/limit, or offset with limit; remove the other style.",
            params.start_line,
            params.end_line,
            params.offset
        ));
    }

    if has_start_end {
        let start_line = params.start_line.unwrap_or(1);
        if start_line == 0 {
            return Err(anyhow::anyhow!(
                "start_line must be 1 or greater (it is 1-based)."
            ));
        }

        let limit = if let Some(end_line) = params.end_line {
            if end_line == 0 {
                return Err(anyhow::anyhow!(
                    "end_line must be 1 or greater (it is 1-based)."
                ));
            }
            if end_line < start_line {
                return Err(anyhow::anyhow!(
                    "end_line ({}) must be greater than or equal to start_line ({}).",
                    end_line,
                    start_line
                ));
            }
            end_line.saturating_sub(start_line).saturating_add(1)
        } else {
            params.limit.unwrap_or(DEFAULT_LIMIT)
        };

        return Ok(NormalizedReadRange {
            offset: start_line - 1,
            limit,
            style: ReadRangeStyle::StartEnd,
        });
    }

    Ok(NormalizedReadRange {
        offset: params.offset.unwrap_or(0),
        limit: params.limit.unwrap_or(DEFAULT_LIMIT),
        style: ReadRangeStyle::OffsetLimit,
    })
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "Read files (text, images, PDFs, modern Office/OpenDocument files, and bounded text previews from ZIP/TAR/GZIP archives) or list directories. Group independent text reads in one paths call. Text shares a 28 KB page. Use byte_offset and optional byte_limit for long UTF-8 lines instead of line fields. Follow the returned continuation. Always read before editing."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "file_path": {
                    "type": "string",
                    "description": "Path to a file or directory on the host filesystem. Provide this or `paths`."
                },
                "paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Read up to 20 paths in one call, concurrently for text. Each file is returned under its own header; a file that fails to read is reported inline instead of failing the call. Range fields apply to every file. Provide this or `file_path`."
                },
                "start_line": {
                    "type": "integer",
                    "description": "1-based start line for text files. Use with end_line or limit; omit offset."
                },
                "end_line": {
                    "type": "integer",
                    "description": "Inclusive 1-based end line for text files. Defaults to using limit when omitted; omit offset."
                },
                "byte_offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Zero-based UTF-8 byte position for one text file. Do not combine with line fields or paths."
                },
                "byte_limit": {
                    "type": "integer",
                    "minimum": 4,
                    "description": "Maximum text bytes from byte_offset, capped at the page budget."
                },
                "offset": {
                    "type": "integer",
                    "description": "0-based text line or directory entry offset. Use with limit; omit start_line/end_line. Do not mix 0-based offset with 1-based line fields."
                },
                "limit": {
                    "type": "integer",
                    "description": "Max text lines (default 5000, subject to page size) or directory entries (capped at 1000). May be used with either start_line or offset, but do not combine the coordinate styles."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> super::ToolExecutionClass {
        super::ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Multi-path mode (N-8): an optional `paths` array reads several
        // files in one call. Each file goes through the normal single-file
        // path (same range handling, same not-found suggestions) and is
        // returned under its own header; a per-file failure is reported
        // inline instead of failing the whole batch.
        if let Some(paths) = multi_read_paths(&input) {
            anyhow::ensure!(
                input.get("byte_offset").is_none() && input.get("byte_limit").is_none(),
                "Use file_path for a byte range. Read each byte range separately."
            );
            anyhow::ensure!(
                paths.len() <= MAX_MULTI_READ_PATHS,
                "read accepts at most {MAX_MULTI_READ_PATHS} paths per call, got {}",
                paths.len()
            );
            use futures::StreamExt;
            use std::fmt::Write as _;

            let mut template = input;
            if let Some(obj) = template.as_object_mut() {
                obj.remove("paths");
            }
            // Media decoding has a much higher peak and can draw to the terminal.
            let media = paths.iter().any(|path| {
                let path = Path::new(path);
                is_image_file(path) || is_pdf_file(path)
            });
            let width = if media {
                1
            } else {
                crate::alphacode_app_core::agent::parallel_tools::parallel_read_only_cap()
                    .min(MULTI_READ_WIDTH)
            };
            let headers = paths.iter().map(|p| p.len() + 16).sum::<usize>();
            let aggregate = multi_read_aggregate_bytes(paths.len());
            let budget = aggregate.saturating_sub(headers) / paths.len();
            anyhow::ensure!(
                budget >= 256,
                "Path labels exceed the page budget. Use fewer paths."
            );
            // Keep idle slots moving even when the first path is slow. Only
            // construct inputs on admission, and consume media one at a time.
            let jobs = (0..paths.len()).map(|index| {
                let mut args = template.clone();
                args["file_path"] = Value::String(paths[index].clone());
                let read = read_one(args, ctx.clone(), budget);
                async move { (index, read.await) }
            });
            let mut reads = futures::stream::iter(jobs).buffer_unordered(width);
            let mut pending: Vec<Option<_>> = (0..paths.len()).map(|_| None).collect();
            let mut output = String::with_capacity(aggregate);
            let mut images = Vec::new();
            let mut image_bytes = 0usize;
            let mut pages = Vec::with_capacity(paths.len());
            for (index, path) in paths.iter().enumerate() {
                if index > 0 {
                    output.push_str("\n\n");
                }
                let _ = writeln!(output, "===== {path} =====");
                let read_out = loop {
                    if let Some(result) = pending[index].take() {
                        break result;
                    }
                    let (slot, result) = reads
                        .next()
                        .await
                        .ok_or_else(|| anyhow::anyhow!("one read per requested path"))?;
                    pending[slot] = Some(result);
                };
                if ctx
                    .graceful_shutdown_signal
                    .as_ref()
                    .is_some_and(|signal| signal.is_set())
                {
                    anyhow::bail!("Read interrupted.");
                }
                match read_out {
                    Ok(out) => {
                        pages.push(out.metadata);
                        // Text pages have already been bounded at a line boundary.
                        if out.output.len() > budget + 96 {
                            output.push_str(crate::util::truncate_str(&out.output, budget));
                            output.push_str("\n[Preview cut short. Read this path separately.]");
                        } else {
                            output.push_str(&out.output);
                        }
                        for image in out.images {
                            // Across the entire call allow one single-image payload.
                            if image_bytes.saturating_add(image.data.len()) <= 28 * 1024 * 1024 {
                                image_bytes += image.data.len();
                                images.push(image);
                            } else {
                                output.push_str(
                                    "\n[Attachment omitted. Read this image separately.]",
                                );
                            }
                        }
                    }
                    Err(error) => {
                        pages.push(None);
                        let message = format!("Error reading {path}: {error:#}");
                        output.push_str(crate::util::truncate_str(&message, budget));
                    }
                }
            }
            drop(reads);
            let mut result = ToolOutput::new(output)
                .with_title(format!("{} files", paths.len()))
                .with_metadata(json!({ "tool": "read", "paths": paths, "pages": pages }));
            result.images = images;
            return Ok(result);
        }
        read_one(input, ctx, TEXT_PAGE_BYTES).await
    }
}

async fn read_one(input: Value, ctx: ToolContext, budget: usize) -> Result<ToolOutput> {
    // The path is recovered before the range is normalized, because a bare
    // string or a truncated payload made `from_value` fail with "missing
    // field `file_path`" for a call that named the file correctly — and
    // `read` is the tool a model reaches for to recover, so a failed read
    // costs the whole turn.
    if ctx
        .graceful_shutdown_signal
        .as_ref()
        .is_some_and(|signal| signal.is_set())
    {
        anyhow::bail!("Read interrupted.");
    }
    let params = ReadInput::from_value(&input)?;
    let byte_range = if input.get("byte_offset").is_some() || input.get("byte_limit").is_some() {
        anyhow::ensure!(
            ["offset", "limit", "start_line", "end_line"]
                .iter()
                .all(|key| input.get(*key).is_none()),
            "Use either byte_offset/byte_limit or line ranges, never both."
        );
        let start = ReadInput::optional_index(&input, "byte_offset")
            .context("Provide byte_offset as a nonnegative integer.")?;
        let limit = if input.get("byte_limit").is_some() {
            ReadInput::optional_index(&input, "byte_limit").context("Invalid byte_limit.")?
        } else {
            budget
        };
        anyhow::ensure!(limit >= 4, "byte_limit must be at least 4 for UTF-8 text.");
        Some((start, limit.min(budget)))
    } else {
        None
    };
    let range = normalize_read_range(&params)?;

    let path = ctx.resolve_path_for_read(Path::new(&params.file_path));

    let metadata = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let suggestions =
                tokio::task::spawn_blocking(move || find_similar_files(&path)).await?;
            if suggestions.is_empty() {
                anyhow::bail!("File not found: {}", params.file_path);
            }
            anyhow::bail!(
                "File not found: {}\nDid you mean: {}",
                params.file_path,
                suggestions.join(", ")
            );
        }
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot access {}", path.display()));
        }
    };
    if byte_range.is_some() {
        anyhow::ensure!(
            metadata.is_file()
                && !is_image_file(&path)
                && !is_pdf_file(&path)
                && !is_office_file(&path)
                && !is_readable_archive(&path),
            "Byte ranges require a regular UTF-8 text file."
        );
    }
    if metadata.is_dir() {
        let listing = read_directory(&path, &params.file_path, range, budget);
        return if let Some(signal) = &ctx.graceful_shutdown_signal {
            tokio::select! {
                biased;
                _ = signal.notified() => anyhow::bail!("Read interrupted."),
                result = listing => result,
            }
        } else {
            listing.await
        };
    }
    anyhow::ensure!(
        metadata.is_file(),
        "Cannot read special file {}",
        path.display()
    );

    // Check for image files and display in terminal if supported
    if is_image_file(&path) {
        return tokio::task::spawn_blocking(move || handle_image_file(&path, &params.file_path))
            .await?;
    }

    // Check for PDF files and extract text
    if is_pdf_file(&path) {
        return tokio::task::spawn_blocking(move || handle_pdf_file(&path, &params.file_path))
            .await?;
    }
    if is_office_file(&path) {
        return tokio::task::spawn_blocking(move || handle_office_file(&path, &params.file_path))
            .await?;
    }
    if is_readable_archive(&path) {
        return tokio::task::spawn_blocking(move || handle_archive_file(&path, &params.file_path))
            .await?;
    }

    let file = tokio::fs::File::open(&path)
        .await
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let capacity = if metadata.len() >= LARGE_FILE_BUFFER as u64 && range.offset > 0 {
        LARGE_FILE_BUFFER
    } else {
        BINARY_DETECT_SIZE
    };
    let mut reader = tokio::io::BufReader::with_capacity(capacity, file);
    let binary = if has_binary_extension(&path) {
        true
    } else {
        let sample = reader.fill_buf().await?;
        is_binary_sample(&sample[..sample.len().min(BINARY_DETECT_SIZE)])
    };
    if binary {
        return Ok(ToolOutput::new(format!(
            "Binary file detected: {}\nUse appropriate tools to handle binary files.",
            params.file_path
        )));
    }

    if let Some((start, limit)) = byte_range {
        let out = read_byte_page(reader, &params.file_path, start, limit).await?;
        Bus::global().publish(BusEvent::FileTouch(FileTouch {
            session_id: ctx.session_id.clone(),
            path: path.to_path_buf(),
            op: FileOp::Read,
            intent: None,
            summary: Some(format!("read text at byte {start}")),
            detail: None,
        }));
        return Ok(out);
    }

    // Stream instead of loading the entire file. This keeps memory bounded
    // for large logs and counts lines in the same pass.
    anyhow::ensure!(range.limit > 0, "Text limit must be greater than zero.");
    // A multi-file section may need both line and byte continuations.
    // Leave space for both so the outer page does not cut either hint.
    let text_budget = if budget < TEXT_PAGE_BYTES {
        budget.saturating_sub(96)
    } else {
        budget
    };
    // A deep scan may be awaiting many filesystem reads. Stop promptly
    // on cancellation without publishing partial content as a successful page.
    let scan = read_text_range(&mut reader, range, text_budget);
    let range_read = if let Some(signal) = &ctx.graceful_shutdown_signal {
        tokio::select! {
            biased;
            _ = signal.notified() => anyhow::bail!("Read interrupted."),
            page = scan => page?,
        }
    } else {
        scan.await?
    };
    let mut output = range_read.output;
    let total_lines = range_read.lines_observed;
    let truncated_line_count = range_read.truncated_line_count;
    // When the scan stopped at the end of the requested window, the file
    // continues past it and the line count is a *lower bound*, not an
    // exact total.
    let more_lines = range_read.more_lines;
    let returned_lines = total_lines.saturating_sub(range.offset).min(range.limit);
    let end = if returned_lines == 0 {
        range.offset.min(total_lines)
    } else {
        range.offset.saturating_add(returned_lines)
    };

    // Publish file touch event for swarm coordination
    Bus::global().publish(BusEvent::FileTouch(FileTouch {
        session_id: ctx.session_id.clone(),
        path: path.to_path_buf(),
        op: FileOp::Read,
        intent: None,
        summary: Some(format!(
            "read lines {}-{} of {}",
            range.offset.saturating_add(1),
            end,
            total_lines
        )),
        detail: None,
    }));

    if truncated_line_count > 0 {
        crate::logging::warn(&format!(
            "[tool:read] returned truncated output for {} in session {} (tool_call={} range={}..{} total_lines={} truncated_lines={})",
            params.file_path,
            ctx.session_id,
            ctx.tool_call_id,
            range.offset.saturating_add(1),
            end,
            total_lines,
            truncated_line_count
        ));
    }

    // Add metadata
    if more_lines {
        // The exact number of remaining lines is unknown without reading
        // the rest of the file, so state the lower bound honestly instead
        // of claiming a precise remainder.
        let continuation_hint = match range.style {
            ReadRangeStyle::OffsetLimit => {
                format!("Use `offset={}` to continue.", end)
            }
            ReadRangeStyle::StartEnd => {
                format!("Use `start_line={}` to continue.", end.saturating_add(1))
            }
        };
        output.push_str(&format!("\n[{continuation_hint} more lines remain]"));
    }

    if budget == TEXT_PAGE_BYTES
        && range_read.first_clipped_byte.is_none()
        && let Some(next) = range_read.next_line_byte
        && next >= 1024 * 1024
    {
        output.push_str(&format!(
            "\n[For raw text without line numbers, seek with byte_offset={next}.]"
        ));
    }
    if let Some(next) = range_read.first_clipped_byte {
        output.push_str(&format!(
            "\n[Clipped line. Read file_path with byte_offset={next} for omitted text.]"
        ));
    }

    if output.is_empty() {
        let message = if total_lines == 0 {
            "(empty file)".to_string()
        } else if more_lines {
            format!("(no lines in the requested range; file has at least {total_lines} lines)")
        } else {
            format!("(no lines in the requested range; file contains {total_lines} lines)")
        };
        Ok(ToolOutput::new(message).with_metadata(json!({
            "tool": "read",
            "path": params.file_path,
            "lines": 0,
            "total_lines": total_lines,
            "total_lines_is_lower_bound": more_lines,
        })))
    } else {
        Ok(ToolOutput::new(output)
            .with_title(params.file_path.clone())
            .with_metadata(json!({
                "tool": "read",
                "path": params.file_path,
                "start_line": range.offset.saturating_add(1),
                "end_line": end,
                "has_more": more_lines,
                "next_offset": more_lines.then_some(end),
                "next_line_byte": range_read.next_line_byte,
                "total_lines": total_lines,
                "total_lines_is_lower_bound": more_lines,
                "truncated_lines": truncated_line_count,
                "first_clipped_byte": range_read.first_clipped_byte,
            })))
    }
}

/// Enumerate only this directory, including hidden entries, without opening
/// children or following directory links. Bound output and retain pagination.
async fn read_directory(
    path: &Path,
    display_path: &str,
    range: NormalizedReadRange,
    budget: usize,
) -> Result<ToolOutput> {
    // One blocking task for the whole listing. The tokio::fs shape paid
    // a blocking-pool round trip per entry (next_entry plus file_type),
    // so a 1,000-entry directory was ~2,000 task spawns.
    let path = path.to_path_buf();
    let display_path = display_path.to_string();
    tokio::task::spawn_blocking(move || {
        read_directory_blocking(&path, &display_path, range, budget)
    })
    .await?
}

fn read_directory_blocking(
    path: &Path,
    display_path: &str,
    range: NormalizedReadRange,
    budget: usize,
) -> Result<ToolOutput> {
    const MAX_DIRECTORY_ENTRIES: usize = 1000;
    let limit = range.limit.min(MAX_DIRECTORY_ENTRIES);
    anyhow::ensure!(limit > 0, "Directory limit must be greater than zero.");
    let directory = std::fs::read_dir(path)
        .with_context(|| format!("Cannot list directory {}", path.display()))?;
    // Select a contiguous prefix in enumeration order before sorting.
    // Trimming after sorting would skip unseen names on the following page.
    let mut output = if budget < TEXT_PAGE_BYTES {
        String::from("Directory:\n")
    } else {
        format!("Directory: {display_path}\n")
    };
    const FOOTER_BYTES: usize = 128;
    let mut remaining = budget.saturating_sub(output.len() + FOOTER_BYTES);
    let mut skipped = 0;
    let mut entries = Vec::new();
    let mut more = false;
    for entry in directory {
        let entry =
            entry.with_context(|| format!("Cannot enumerate directory {}", path.display()))?;
        if skipped < range.offset {
            skipped += 1;
            continue;
        }
        if entries.len() == limit {
            more = true;
            break;
        }
        let kind = entry.file_type()?;
        // Escape controls in filenames so listing an untrusted folder cannot
        // inject terminal escapes or forge output rows.
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        let mut name = String::with_capacity(file_name.len());
        for ch in file_name.chars() {
            if ch.is_control() {
                name.extend(ch.escape_default());
            } else {
                name.push(ch);
            }
        }
        let suffix = if kind.is_symlink() {
            "@"
        } else if kind.is_dir() {
            "/"
        } else {
            ""
        };
        let row_bytes = name.len() + suffix.len() + 1;
        if row_bytes > remaining {
            anyhow::ensure!(
                !entries.is_empty(),
                "Directory entry exceeds the page budget. Read this directory separately."
            );
            more = true;
            break;
        }
        remaining -= row_bytes;
        entries.push((!kind.is_dir(), name, suffix));
    }
    entries.sort_unstable();
    let next_offset = range.offset.saturating_add(entries.len());
    for (_, name, suffix) in &entries {
        output.push_str(name);
        output.push_str(suffix);
        output.push('\n');
    }
    if entries.is_empty() && !more {
        output.push_str(if range.offset == 0 {
            "(empty directory)\n"
        } else {
            "(no entries in the requested range)\n"
        });
    }
    if more {
        output.push_str(&format!(
            "\n[More entries remain. Use offset={next_offset} and limit={limit}. Changes may reorder entries.]"
        ));
    }
    Ok(ToolOutput::new(output)
        .with_title(display_path)
        .with_metadata(json!({
            "tool": "read", "path": display_path, "type": "directory",
            "entries": entries.len(), "offset": range.offset, "has_more": more,
            "next_offset": more.then_some(next_offset),
        })))
}

/// Seek instead of rescanning the prefix. A one-byte lookahead distinguishes
/// a full final page from a page that ends exactly before more data.
async fn read_byte_page(
    mut reader: tokio::io::BufReader<tokio::fs::File>,
    path: &str,
    start: usize,
    limit: usize,
) -> Result<ToolOutput> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if start > 0 {
        reader.seek(std::io::SeekFrom::Start(start as u64)).await?;
    }
    let mut bytes = Vec::with_capacity(limit + 1);
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    let page = &bytes[..limit.min(bytes.len())];
    if page.first().is_some_and(|&byte| byte & 0xc0 == 0x80) {
        let skip = page.iter().take_while(|&&byte| byte & 0xc0 == 0x80).count();
        anyhow::ensure!(skip <= 3, "Invalid UTF-8 text at byte {start}.");
        anyhow::bail!(
            "Inside a UTF-8 character. Use byte_offset={}.",
            start.saturating_add(skip)
        );
    }
    let body = match std::str::from_utf8(page) {
        Ok(text) => text,
        Err(err) if err.error_len().is_none() && bytes.len() > limit => {
            std::str::from_utf8(&page[..err.valid_up_to()])?
        }
        Err(err) => anyhow::bail!(
            "Invalid UTF-8 at byte {}.",
            start.saturating_add(err.valid_up_to())
        ),
    };
    anyhow::ensure!(
        !body.contains('\0'),
        "Binary data encountered in text range."
    );
    let end = start.saturating_add(body.len());
    let more = bytes.len() > body.len();
    let mut output = body.to_owned();
    if more {
        output.push_str(&format!("\n[Continue with byte_offset={end}]"));
    } else if output.is_empty() {
        output.push_str("(end of file)");
    }
    Ok(ToolOutput::new(output)
        .with_title(path.to_owned())
        .with_metadata(json!({
            "tool": "read", "path": path, "byte_offset": start, "bytes": body.len(),
            "has_more": more, "next_byte_offset": more.then_some(end),
        })))
}

/// The outcome of a bounded range read.
struct RangeRead {
    /// The rendered lines for the requested window.
    output: String,
    /// Number of lines observed while scanning.
    ///
    /// This is **exact** when `more_lines` is false. When `more_lines` is
    /// true it is a **lower bound**: the file contains at least this many
    /// lines, and the scan stopped before reaching the end of the file.
    lines_observed: usize,
    /// Number of lines whose content was truncated at `MAX_LINE_LEN`.
    truncated_line_count: usize,
    first_clipped_byte: Option<usize>,
    /// Start of the first unreturned line, excluding any speculative lookahead.
    next_line_byte: Option<usize>,
    /// True when the file continues past the requested window.
    ///
    /// The previous implementation scanned the whole file to count lines it
    /// never returned, so a 200k-line file was read in full to serve a
    /// 5 000-line window — a 40x I/O amplification. The scan now stops at the
    /// end of the window and reports the count as a lower bound instead.
    more_lines: bool,
}

/// Count skipped lines a buffer at a time. A deep offset must not allocate,
/// decode, or perform an async read for every preceding line.
async fn skip_lines(
    reader: &mut tokio::io::BufReader<tokio::fs::File>,
    target: usize,
) -> Result<(usize, usize)> {
    let mut position = 0usize;
    let mut skipped = 0usize;
    let mut partial = false;
    while skipped < target {
        let bytes = reader.fill_buf().await?;
        if bytes.is_empty() {
            return Ok((skipped.saturating_add(usize::from(partial)), position));
        }
        let needed = target - skipped;
        // Count complete buffers with memchr's bulk count. Locate individual
        // separators only near the requested line, or for shallow skips.
        let consumed = if needed > 128 {
            let count = memchr::memchr_iter(b'\n', bytes).count();
            if count < needed {
                skipped += count;
                bytes.len()
            } else {
                skipped = target;
                memchr::memchr_iter(b'\n', bytes)
                    .nth(needed - 1)
                    .context("Missing line boundary in read buffer")?
                    + 1
            }
        } else {
            let mut consumed = bytes.len();
            for pos in memchr::memchr_iter(b'\n', bytes) {
                skipped += 1;
                if skipped == target {
                    consumed = pos + 1;
                    break;
                }
            }
            consumed
        };
        partial = bytes[consumed - 1] != b'\n';
        position = position.saturating_add(consumed);
        reader.consume(consumed);
    }
    Ok((skipped, position))
}

/// Page at whole-line boundaries. A line that would cross the byte budget
/// belongs to the next page, including when it is the final unterminated line.
async fn read_text_range(
    reader: &mut tokio::io::BufReader<tokio::fs::File>,
    range: NormalizedReadRange,
    budget: usize,
) -> Result<RangeRead> {
    let mut output = String::with_capacity((range.limit.min(2000) * 80).min(budget));
    let line_limit = MAX_LINE_LEN.min(budget.saturating_sub(32));
    let mut line_bytes = Vec::with_capacity(line_limit + 1);
    let mut line_len = 0usize;
    let mut last_byte = None;
    let (mut total_lines, mut line_start) = skip_lines(reader, range.offset).await?;
    let mut first_clipped_byte = None;
    let mut truncated_line_count = 0usize;
    let end_exclusive = range.next_offset();

    let more_lines = loop {
        if total_lines >= end_exclusive {
            break !reader.fill_buf().await?.is_empty();
        }
        let bytes = reader.fill_buf().await?;
        let at_eof = bytes.is_empty();
        if at_eof && line_len == 0 {
            break false;
        }
        let newline = memchr::memchr(b'\n', bytes);
        let len = newline.unwrap_or(bytes.len());
        if len > 0 {
            let remaining = (line_limit + 1).saturating_sub(line_bytes.len());
            line_bytes.extend_from_slice(&bytes[..len.min(remaining)]);
            line_len = line_len.saturating_add(len);
            last_byte = Some(bytes[len - 1]);
        }
        reader.consume(len + usize::from(newline.is_some()));
        if newline.is_none() && !at_eof {
            // Once this line must be clipped, its shortest possible rendering
            // includes the number, tab, ellipsis and newline. A UTF-8 boundary
            // can remove at most three bytes. Avoid scanning a giant next line
            // when even that minimum cannot fit the nonempty current page.
            if !output.is_empty()
                && line_len > line_limit.saturating_add(1)
                && budget.saturating_sub(output.len()) < line_limit.saturating_add(7)
            {
                break true;
            }
            continue;
        }

        let previous_len = output.len();
        let previous_truncated = truncated_line_count;
        append_read_line(
            &mut output,
            ReadLinePreview {
                index: total_lines,
                len: line_len,
                last_byte,
                ended_with_newline: newline.is_some(),
                bytes: &line_bytes,
            },
            line_limit,
            &mut truncated_line_count,
        )?;
        if previous_len > 0 && output.len() > budget {
            output.truncate(previous_len);
            truncated_line_count = previous_truncated;
            break true;
        }
        if first_clipped_byte.is_none() && truncated_line_count > previous_truncated {
            let prefix = &line_bytes[..line_limit.min(line_bytes.len())];
            let shown = std::str::from_utf8(prefix).map_or_else(|err| err.valid_up_to(), str::len);
            first_clipped_byte = Some(line_start.saturating_add(shown));
        }
        line_start = line_start
            .saturating_add(line_len)
            .saturating_add(usize::from(newline.is_some()));
        total_lines = total_lines.saturating_add(1);
        if at_eof {
            break false;
        }
        line_len = 0;
        last_byte = None;
        line_bytes.clear();
    };

    Ok(RangeRead {
        output,
        lines_observed: total_lines,
        next_line_byte: more_lines.then_some(line_start),
        first_clipped_byte,
        truncated_line_count,
        more_lines,
    })
}

struct ReadLinePreview<'a> {
    index: usize,
    len: usize,
    last_byte: Option<u8>,
    ended_with_newline: bool,
    bytes: &'a [u8],
}

fn append_read_line(
    output: &mut String,
    line: ReadLinePreview<'_>,
    line_limit: usize,
    truncated_line_count: &mut usize,
) -> Result<()> {
    use std::fmt::Write as _;

    let line_num = line.index.saturating_add(1);
    let effective_len = line.len.saturating_sub(usize::from(
        line.ended_with_newline && line.last_byte == Some(b'\r'),
    ));
    if effective_len > line_limit {
        *truncated_line_count = truncated_line_count.saturating_add(1);
        let prefix_len = line_limit.min(line.bytes.len());
        let prefix = match std::str::from_utf8(&line.bytes[..prefix_len]) {
            Ok(prefix) => prefix,
            Err(error) if error.error_len().is_none() => {
                std::str::from_utf8(&line.bytes[..error.valid_up_to()])?
            }
            Err(error) => return Err(error.into()),
        };
        let _ = writeln!(output, "{line_num:>5}\t{prefix}...");
    } else {
        let bytes = &line.bytes[..effective_len.min(line.bytes.len())];
        let content = std::str::from_utf8(bytes)?;
        let _ = writeln!(output, "{line_num:>5}\t{content}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;

fn extension_matches(path: &Path, candidates: &[&str]) -> bool {
    // Case-insensitive comparison without allocating a lowercased copy
    // on every read. A non-UTF-8 extension cannot equal an ASCII one.
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            candidates
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
}

fn has_binary_extension(path: &Path) -> bool {
    extension_matches(
        path,
        &[
            "png", "jpg", "jpeg", "gif", "bmp", "ico", "webp", "zip", "tar", "gz", "bz2", "xz",
            "7z", "rar", "doc", "docx", "docm", "dotx", "dotm", "xls", "xlsx", "xlsm", "xltx",
            "xltm", "ppt", "pptx", "pptm", "potx", "potm", "ppsx", "ppsm", "odt", "ods", "odp",
            "exe", "dll", "so", "dylib", "o", "a", "class", "pyc", "wasm", "mp3", "mp4", "avi",
            "mov", "mkv", "flac", "ogg", "wav",
        ],
    )
}

fn is_binary_sample(bytes: &[u8]) -> bool {
    let null_count = bytes.iter().filter(|&&byte| byte == 0).count();
    if null_count > bytes.len() / 10 {
        return true;
    }

    // An incomplete final code point may continue in the next buffer.
    let sample = match std::str::from_utf8(bytes) {
        Ok(sample) => sample,
        Err(error) if error.error_len().is_none() => {
            let Ok(prefix) = std::str::from_utf8(&bytes[..error.valid_up_to()]) else {
                return true;
            };
            prefix
        }
        Err(_) => return true,
    };
    let mut char_count = 0;
    let mut control_count = 0usize;
    for ch in sample.chars() {
        char_count += 1;
        if ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\u{000c}') {
            control_count += 1;
        }
    }
    control_count.saturating_mul(10) > char_count
}

#[cfg(test)]
fn is_binary_file(path: &Path) -> bool {
    use std::io::Read as _;

    has_binary_extension(path)
        || std::fs::File::open(path).is_ok_and(|mut file| {
            let mut sample = [0; BINARY_DETECT_SIZE];
            file.read(&mut sample)
                .is_ok_and(|len| is_binary_sample(&sample[..len]))
        })
}

fn find_similar_files(path: &Path) -> Vec<String> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let Some(filename) = path.file_name() else {
        return Vec::new();
    };
    let target_name = filename.to_string_lossy().to_lowercase();

    let mut suggestions = Vec::new();

    // Strategy 1: exact sibling files in the same directory
    if let Ok(entries) = std::fs::read_dir(parent) {
        let mut scored: Vec<(usize, String)> = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let score = file_name_similarity_score(&name, &target_name);
            if score == usize::MAX {
                continue;
            }
            // Keep the best three in stable enumeration order. Build a full
            // display path only for candidates that make the shortlist.
            let slot = scored.partition_point(|(prior, _)| *prior <= score);
            if slot < 3 {
                if scored.len() == 3 {
                    scored.pop();
                }
                scored.insert(slot, (score, entry.path().display().to_string()));
            }
        }
        suggestions = scored.into_iter().map(|(_, path)| path).collect();
    }

    // Strategy 2: if no sibling matches, try parent's parent (common typo)
    if suggestions.is_empty()
        && let Some(grandparent) = parent.parent()
        && let Ok(entries) = std::fs::read_dir(grandparent)
    {
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let score = file_name_similarity_score(&name, &target_name);
            if score <= 2 {
                suggestions.push(entry.path().display().to_string());
                if suggestions.len() >= 3 {
                    break;
                }
            }
        }
    }

    suggestions
}

fn file_name_similarity_score(name: &str, target: &str) -> usize {
    if *name == *target {
        0
    } else if name.contains(target) || target.contains(name) {
        1
    } else {
        // Extension-aware: penalize mismatched extensions (e.g. .rs vs .ts)
        // Both names were lowercased before scoring. Borrow UTF-8 slices
        // for their stems and extensions without allocating per candidate.
        let target_path = Path::new(target);
        let name_path = Path::new(name);
        let target_ext = target_path.extension();
        let ext_penalty = if target_ext.is_some() && target_ext != name_path.extension() {
            2
        } else {
            0
        };
        let target_stem = target_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let name_stem = name_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");

        if !target_stem.is_empty() && !name_stem.is_empty() {
            // Check stem containment first (very fast)
            if name_stem.contains(target_stem) || target_stem.contains(name_stem) {
                return 1 + ext_penalty;
            }
            let max_len = target_stem.len().max(name_stem.len());
            if max_len == 0 {
                return usize::MAX;
            }
            // Edit distance is at least the length difference, so most
            // siblings in a large directory skip the quadratic DP.
            if target_stem.len().abs_diff(name_stem.len()) <= max_len / 3 {
                let dist = levenshtein_distance(target_stem, name_stem);
                if dist <= max_len / 3 && dist > 0 {
                    return 2 + dist + ext_penalty;
                }
            }
        }

        // Fallback: full name Levenshtein, with the same length prefilter.
        let max_len = target.len().max(name.len());
        if max_len == 0 || target.len().abs_diff(name.len()) > max_len / 3 {
            return usize::MAX;
        }
        let dist = levenshtein_distance(target, name);
        if dist <= max_len / 3 && dist > 0 {
            2 + dist + ext_penalty
        } else {
            usize::MAX
        }
    }
}

fn levenshtein_distance(a: &str, b: &str) -> usize {
    crate::alphacode_core::util::levenshtein(a, b)
}

/// Check if a file is an image based on extension
fn is_image_file(path: &Path) -> bool {
    extension_matches(path, &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"])
}

/// Handle reading an image file - display in terminal if supported AND return base64 for model vision
fn handle_image_file(path: &Path, file_path: &str) -> Result<ToolOutput> {
    let metadata = std::fs::metadata(path)?;
    let file_size = metadata.len();
    if file_size > MAX_IMAGE_READ_BYTES {
        return Ok(ToolOutput::new(format!(
            "Image: {file_path} ({:.1} MB)\nImage exceeds the safe read limit of {} MB and was not loaded.",
            file_size as f64 / 1024.0 / 1024.0,
            MAX_IMAGE_READ_BYTES / (1024 * 1024)
        ))
        .with_title(format!("📷 {file_path}")));
    }

    let protocol = ImageProtocol::detect();

    use std::io::Read as _;
    let mut data = Vec::with_capacity(file_size as usize);
    std::fs::File::open(path)?
        .take(MAX_IMAGE_READ_BYTES.saturating_add(1))
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_IMAGE_READ_BYTES {
        return Ok(ToolOutput::new(format!(
            "Image: {file_path}\nImage grew beyond the safe read limit and was not loaded."
        ))
        .with_title(format!("📷 {file_path}")));
    }

    let dimensions = get_image_dimensions_from_data(&data);

    let dim_str = dimensions
        .map(|(w, h)| format!("{}x{}", w, h))
        .unwrap_or_else(|| "unknown".to_string());

    let size_str = if file_size < 1024 {
        format!("{} bytes", file_size)
    } else if file_size < 1024 * 1024 {
        format!("{:.1} KB", file_size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", file_size as f64 / 1024.0 / 1024.0)
    };

    let mut terminal_displayed = false;
    if protocol.is_supported() {
        let params = ImageDisplayParams::from_terminal();
        match display_image(path, &params) {
            Ok(true) => {
                terminal_displayed = true;
            }
            Ok(false) => {}
            Err(e) => {
                crate::logging::info(&format!("Warning: Failed to display image: {}", e));
            }
        }
    }

    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let media_type = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        _ => "image/png",
    };

    const MAX_IMAGE_SIZE: u64 = 20 * 1024 * 1024;
    let mut output = if file_size <= MAX_IMAGE_SIZE {
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &data);
        let display_note = if terminal_displayed {
            "Displayed in terminal. "
        } else {
            ""
        };
        ToolOutput::new(format!(
            "Image: {} ({})\nDimensions: {}\n{}Image sent to model for vision analysis.",
            file_path, size_str, dim_str, display_note
        ))
        .with_labeled_image(media_type, b64, file_path.to_string())
    } else {
        let display_note = if terminal_displayed {
            "\nDisplayed in terminal."
        } else {
            ""
        };
        ToolOutput::new(format!(
            "Image: {} ({})\nDimensions: {}\nImage too large for vision (max 20MB).{}",
            file_path, size_str, dim_str, display_note
        ))
    };

    output = output.with_title(format!("📷 {}", file_path));
    Ok(output)
}

/// Get image dimensions from raw data (duplicated from tui::image for convenience)
fn get_image_dimensions_from_data(data: &[u8]) -> Option<(u32, u32)> {
    // PNG: check signature and parse IHDR chunk
    if data.len() > 24 && &data[0..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((width, height));
    }

    // JPEG: look for SOF0/SOF2 markers
    if data.len() > 2 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut i = 2;
        while i + 9 < data.len() {
            if data[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            // SOF0 (baseline) or SOF2 (progressive)
            if marker == 0xC0 || marker == 0xC2 {
                let height = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                let width = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
                return Some((width, height));
            }
            // Skip to next marker
            if i + 3 < data.len() {
                let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
                i += 2 + len;
            } else {
                break;
            }
        }
    }

    // GIF: parse header
    if data.len() > 10 && (&data[0..6] == b"GIF87a" || &data[0..6] == b"GIF89a") {
        let width = u16::from_le_bytes([data[6], data[7]]) as u32;
        let height = u16::from_le_bytes([data[8], data[9]]) as u32;
        return Some((width, height));
    }

    None
}

/// Check if a file is a PDF based on extension
fn is_pdf_file(path: &Path) -> bool {
    extension_matches(path, &["pdf"])
}

fn is_office_file(path: &Path) -> bool {
    extension_matches(
        path,
        &[
            "docx", "docm", "dotx", "dotm", "xlsx", "xlsm", "xltx", "xltm", "pptx", "pptm", "potx",
            "potm", "ppsx", "ppsm", "odt", "ods", "odp",
        ],
    )
}

fn is_readable_archive(path: &Path) -> bool {
    extension_matches(path, &["zip", "tar", "gz", "tgz"])
}

fn append_archive_text<R: Read>(
    name: &str,
    member: R,
    remaining_bytes: &mut u64,
    output: &mut String,
) -> Result<()> {
    let mut bytes = Vec::new();
    member
        .take((*remaining_bytes).saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("Could not read archive entry {name}"))?;
    anyhow::ensure!(
        bytes.len() as u64 <= *remaining_bytes,
        "Archive contents exceed the 16 MiB expanded text limit"
    );
    *remaining_bytes -= bytes.len() as u64;
    if is_binary_sample(&bytes[..bytes.len().min(BINARY_DETECT_SIZE)]) {
        return Ok(());
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(());
    };
    let remaining_output = MAX_OFFICE_OUTPUT_BYTES.saturating_sub(output.len());
    if remaining_output == 0 {
        return Ok(());
    }
    let heading = format!("\n--- {} ---\n", crate::util::truncate_str(name, 512));
    output.push_str(crate::util::truncate_str(&heading, remaining_output));
    let available = MAX_OFFICE_OUTPUT_BYTES.saturating_sub(output.len());
    output.push_str(crate::util::truncate_str(&text, available));
    Ok(())
}

fn finish_archive_output(display_path: &str, output: String, truncated: bool) -> ToolOutput {
    let preview = crate::util::truncate_str(&output, MAX_OFFICE_OUTPUT_BYTES);
    let note = if truncated || output.len() > MAX_OFFICE_OUTPUT_BYTES {
        "\n\n[Archive text preview capped. Attach a smaller archive or a specific extracted file for more.]"
    } else {
        ""
    };
    ToolOutput::new(format!(
        "Archive text preview: {display_path}\n{}{}",
        if preview.is_empty() {
            "No readable text files were found."
        } else {
            preview
        },
        note
    ))
}

fn append_tar_entries<R: Read>(
    reader: R,
    remaining: &mut u64,
    output: &mut String,
) -> Result<bool> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive.entries().context("Could not read TAR archive")?;
    for (index, entry) in entries.enumerate() {
        anyhow::ensure!(
            index < MAX_CHAT_ARCHIVE_ENTRIES,
            "Archive contains too many entries (limit: 128)"
        );
        let mut entry = entry.context("Could not read TAR entry")?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "unnamed".to_string());
        append_archive_text(&name, &mut entry, remaining, output)?;
        if output.len() >= MAX_OFFICE_OUTPUT_BYTES {
            return Ok(true);
        }
    }
    Ok(false)
}

fn handle_archive_file(path: &Path, display_path: &str) -> Result<ToolOutput> {
    let metadata = std::fs::metadata(path).context("Could not inspect archive")?;
    anyhow::ensure!(
        metadata.len() <= MAX_CHAT_ARCHIVE_BYTES,
        "Archive exceeds the 64 MiB compressed size limit"
    );
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut remaining = MAX_CHAT_ARCHIVE_EXPANDED_BYTES;
    let mut output = String::new();
    let mut truncated = false;
    match extension.as_str() {
        "zip" => {
            let file = std::fs::File::open(path).context("Could not open archive")?;
            let mut archive = zip::ZipArchive::new(file).context("Could not open ZIP archive")?;
            anyhow::ensure!(
                archive.len() <= MAX_CHAT_ARCHIVE_ENTRIES,
                "Archive contains too many entries (limit: 128)"
            );
            for index in 0..archive.len() {
                let mut entry = archive
                    .by_index(index)
                    .context("Could not open ZIP entry")?;
                if entry.is_dir() {
                    continue;
                }
                let name = entry
                    .name()
                    .context("Could not read ZIP entry name")?
                    .into_owned();
                append_archive_text(&name, &mut entry, &mut remaining, &mut output)?;
                if output.len() >= MAX_OFFICE_OUTPUT_BYTES {
                    truncated = true;
                    break;
                }
            }
        }
        "tar" => {
            let file = std::fs::File::open(path).context("Could not open archive")?;
            truncated = append_tar_entries(file, &mut remaining, &mut output)?;
        }
        "gz" if !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".tar.gz")) =>
        {
            let file = std::fs::File::open(path).context("Could not open compressed file")?;
            let mut decoder = flate2::read::GzDecoder::new(file);
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("compressed file");
            let label = name
                .get(..name.len().saturating_sub(3))
                .filter(|label| !label.is_empty())
                .unwrap_or("compressed file");
            append_archive_text(label, &mut decoder, &mut remaining, &mut output)?;
        }
        "gz" | "tgz" => {
            let file = std::fs::File::open(path).context("Could not open archive")?;
            let decoder = flate2::read::GzDecoder::new(file);
            // Bound the decompressed TAR stream itself as the tar iterator may
            // consume metadata and non-file entries while advancing.
            let bounded_decoder = decoder.take(MAX_CHAT_ARCHIVE_EXPANDED_BYTES + 1);
            truncated = append_tar_entries(bounded_decoder, &mut remaining, &mut output)?;
        }
        _ => anyhow::bail!("Unsupported archive format"),
    }
    Ok(finish_archive_output(
        display_path,
        output,
        truncated || remaining == 0,
    ))
}

fn office_part_number(name: &str, prefix: &str, suffix: &str) -> Option<u32> {
    name.strip_prefix(prefix)?
        .strip_suffix(suffix)?
        .parse::<u32>()
        .ok()
}

fn read_office_member(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    remaining_bytes: &mut u64,
) -> Result<String> {
    let member = archive
        .by_name(name)
        .with_context(|| format!("Office document is missing {name}"))?;
    let size = member.size();
    anyhow::ensure!(
        size <= *remaining_bytes,
        "Office document expands beyond the 16 MiB text limit"
    );
    let capacity = usize::try_from(size).context("Office XML member is too large")?;
    let mut bytes = Vec::with_capacity(capacity);
    member
        .take((*remaining_bytes).saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("Could not extract {name} from the Office document"))?;
    anyhow::ensure!(
        bytes.len() as u64 <= *remaining_bytes,
        "Office document expands beyond the 16 MiB text limit"
    );
    *remaining_bytes -= bytes.len() as u64;
    String::from_utf8(bytes).with_context(|| format!("Office XML member {name} is not UTF-8"))
}

fn xml_paragraph_text(xml: &str, paragraph_tag: &str) -> Result<String> {
    let document = roxmltree::Document::parse(xml).context("Office XML is malformed")?;
    let mut output = String::new();
    for paragraph in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == paragraph_tag)
    {
        let text = paragraph
            .descendants()
            .filter(|node| node.is_text())
            .filter_map(|node| node.text())
            .collect::<String>();
        if !text.is_empty() {
            output.push_str(&text);
            output.push('\n');
        }
    }
    Ok(output)
}

fn append_office_output(output: &mut String, text: &str) -> bool {
    let remaining = MAX_OFFICE_OUTPUT_BYTES.saturating_sub(output.len());
    if text.len() <= remaining {
        output.push_str(text);
        true
    } else {
        output.push_str(crate::util::truncate_str(text, remaining));
        false
    }
}

fn handle_office_file(path: &Path, display_path: &str) -> Result<ToolOutput> {
    let metadata = std::fs::metadata(path).context("Could not inspect Office document")?;
    anyhow::ensure!(
        metadata.len() <= MAX_OFFICE_ARCHIVE_BYTES,
        "Office document exceeds the 64 MiB compressed size limit"
    );
    let file = std::fs::File::open(path).context("Could not open Office document")?;
    let mut archive =
        zip::ZipArchive::new(file).context("Could not open Office document archive")?;
    anyhow::ensure!(
        archive.len() <= MAX_OFFICE_ARCHIVE_ENTRIES,
        "Office document contains too many archive entries"
    );
    let mut remaining_bytes = MAX_OFFICE_XML_BYTES;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let text = match extension.as_str() {
        "docx" | "docm" | "dotx" | "dotm" => {
            let xml = read_office_member(&mut archive, "word/document.xml", &mut remaining_bytes)?;
            xml_paragraph_text(&xml, "p")?
        }
        "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => {
            let mut slides = (0..archive.len())
                .filter_map(|index| {
                    archive
                        .by_index(index)
                        .ok()
                        .and_then(|entry| entry.name().ok().map(|name| name.into_owned()))
                })
                .filter(|name| office_part_number(name, "ppt/slides/slide", ".xml").is_some())
                .collect::<Vec<_>>();
            slides.sort_by_key(|name| {
                office_part_number(name, "ppt/slides/slide", ".xml").unwrap_or(u32::MAX)
            });
            let mut output = String::new();
            for (index, slide) in slides.iter().enumerate() {
                let xml = read_office_member(&mut archive, slide, &mut remaining_bytes)?;
                output.push_str(&format!("Slide {}\n", index + 1));
                output.push_str(&xml_paragraph_text(&xml, "p")?);
            }
            output
        }
        "odt" | "odp" => {
            let xml = read_office_member(&mut archive, "content.xml", &mut remaining_bytes)?;
            xml_paragraph_text(&xml, "p")?
        }
        "xlsx" | "xlsm" | "xltx" | "xltm" => {
            let shared = if archive
                .file_names()
                .filter_map(Result::ok)
                .any(|name| name == "xl/sharedStrings.xml")
            {
                let xml =
                    read_office_member(&mut archive, "xl/sharedStrings.xml", &mut remaining_bytes)?;
                let document =
                    roxmltree::Document::parse(&xml).context("Office XML is malformed")?;
                document
                    .descendants()
                    .filter(|node| node.is_element() && node.tag_name().name() == "si")
                    .map(|item| {
                        item.descendants()
                            .filter(|node| node.is_element() && node.tag_name().name() == "t")
                            .filter_map(|node| node.text())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let mut sheets = (0..archive.len())
                .filter_map(|index| {
                    archive
                        .by_index(index)
                        .ok()
                        .and_then(|entry| entry.name().ok().map(|name| name.into_owned()))
                })
                .filter(|name| office_part_number(name, "xl/worksheets/sheet", ".xml").is_some())
                .collect::<Vec<_>>();
            sheets.sort_by_key(|name| {
                office_part_number(name, "xl/worksheets/sheet", ".xml").unwrap_or(u32::MAX)
            });
            let mut output = String::new();
            'worksheets: for (sheet_index, sheet) in sheets.iter().enumerate() {
                if output.len() >= MAX_OFFICE_OUTPUT_BYTES {
                    break;
                }
                let xml = read_office_member(&mut archive, sheet, &mut remaining_bytes)?;
                let document =
                    roxmltree::Document::parse(&xml).context("Office XML is malformed")?;
                if !append_office_output(&mut output, &format!("Sheet {}\n", sheet_index + 1)) {
                    break;
                }
                for row in document
                    .descendants()
                    .filter(|node| node.is_element() && node.tag_name().name() == "row")
                {
                    let mut has_cells = false;
                    for cell in row
                        .children()
                        .filter(|node| node.is_element() && node.tag_name().name() == "c")
                    {
                        let reference = cell.attribute("r").unwrap_or("");
                        let raw_value = cell
                            .children()
                            .find(|node| node.is_element() && node.tag_name().name() == "v")
                            .and_then(|node| node.text())
                            .unwrap_or("");
                        let value = if cell.attribute("t") == Some("s") {
                            raw_value
                                .parse::<usize>()
                                .ok()
                                .and_then(|index| shared.get(index))
                                .map(String::as_str)
                                .unwrap_or(raw_value)
                        } else if cell.attribute("t") == Some("inlineStr") {
                            let inline = cell
                                .descendants()
                                .filter(|node| node.is_element() && node.tag_name().name() == "t")
                                .filter_map(|node| node.text())
                                .collect::<String>();
                            if inline.is_empty() {
                                continue;
                            }
                            if has_cells && !append_office_output(&mut output, " | ") {
                                break 'worksheets;
                            }
                            if !append_office_output(&mut output, reference)
                                || !append_office_output(&mut output, "=")
                                || !append_office_output(&mut output, &inline)
                            {
                                break 'worksheets;
                            }
                            has_cells = true;
                            continue;
                        } else {
                            raw_value
                        };
                        if value.is_empty() {
                            continue;
                        }
                        if has_cells && !append_office_output(&mut output, " | ") {
                            break 'worksheets;
                        }
                        if !append_office_output(&mut output, reference)
                            || !append_office_output(&mut output, "=")
                            || !append_office_output(&mut output, value)
                        {
                            break 'worksheets;
                        }
                        has_cells = true;
                    }
                    if has_cells && !append_office_output(&mut output, "\n") {
                        break 'worksheets;
                    }
                }
            }
            output
        }
        "ods" => {
            let xml = read_office_member(&mut archive, "content.xml", &mut remaining_bytes)?;
            let document = roxmltree::Document::parse(&xml).context("Office XML is malformed")?;
            let mut output = String::new();
            'rows: for row in document
                .descendants()
                .filter(|node| node.is_element() && node.tag_name().name() == "table-row")
            {
                let mut has_cells = false;
                for cell in row
                    .children()
                    .filter(|node| node.is_element() && node.tag_name().name() == "table-cell")
                {
                    let mut value = String::new();
                    for paragraph in cell
                        .descendants()
                        .filter(|node| node.is_element() && node.tag_name().name() == "p")
                    {
                        for node in paragraph.descendants() {
                            if let Some(part) = node.text() {
                                value.push_str(part);
                            }
                        }
                    }
                    if value.is_empty() {
                        continue;
                    }
                    if has_cells && !append_office_output(&mut output, " | ") {
                        break 'rows;
                    }
                    if !append_office_output(&mut output, &value) {
                        break 'rows;
                    }
                    has_cells = true;
                }
                if has_cells && !append_office_output(&mut output, "\n") {
                    break 'rows;
                }
            }
            output
        }
        _ => anyhow::bail!("Unsupported Office document format"),
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(ToolOutput::new(format!(
            "Office document: {display_path}\nNo readable text was found."
        )));
    }
    let preview = crate::util::truncate_str(text, MAX_OFFICE_OUTPUT_BYTES);
    Ok(ToolOutput::new(format!(
        "Office document: {display_path}\nExtracted text (preview capped to fit one read page):\n{preview}"
    )))
}

/// Handle reading a PDF file - extract text content
#[cfg(feature = "pdf")]
fn handle_pdf_file(path: &Path, file_path: &str) -> Result<ToolOutput> {
    // Get file metadata
    let metadata = std::fs::metadata(path)?;
    let file_size = metadata.len();

    if file_size > MAX_PDF_READ_BYTES {
        return Ok(ToolOutput::new(format!(
            "PDF: {file_path} ({:.1} MB)\nPDF exceeds the safe extraction limit of {} MB and was not loaded.",
            file_size as f64 / 1024.0 / 1024.0,
            MAX_PDF_READ_BYTES / (1024 * 1024)
        )));
    }

    let size_str = if file_size < 1024 {
        format!("{} bytes", file_size)
    } else if file_size < 1024 * 1024 {
        format!("{:.1} KB", file_size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", file_size as f64 / 1024.0 / 1024.0)
    };

    // Extract text from PDF
    match crate::alphacode_pdf::extract_text(path) {
        Ok(text) => {
            let mut output = String::new();
            output.push_str(&format!("PDF: {} ({})\n", file_path, size_str));
            output.push_str(&format!("{}\n", "=".repeat(60)));

            // pdf_extract uses form feed `\x0c` as the page separator. Count
            // without collecting a potentially huge vector of page slices.
            let page_count = text.matches('\x0c').count() + 1;

            output.push_str(&format!("Pages: {}\n\n", page_count));

            let mut output_chars = output.chars().count();
            let mut output_truncated = false;
            for (i, page) in text.split('\x0c').enumerate() {
                let page_text = page.trim();
                if !page_text.is_empty() {
                    if output_chars >= MAX_PDF_OUTPUT_CHARS {
                        output_truncated = true;
                        break;
                    }
                    output.push_str(&format!("--- Page {} ---\n", i + 1));
                    output_chars += format!("--- Page {} ---\n", i + 1).chars().count();
                    // Cap both individual pages and total returned text.
                    let remaining_chars = MAX_PDF_OUTPUT_CHARS.saturating_sub(output_chars);
                    let page_limit = 10_000.min(remaining_chars);
                    if page_text.chars().count() > page_limit {
                        output.push_str(crate::util::truncate_str(page_text, page_limit));
                        output.push_str("\n... (page truncated)\n");
                        output_chars = MAX_PDF_OUTPUT_CHARS;
                        output_truncated = true;
                        break;
                    } else {
                        output.push_str(page_text);
                        output_chars += page_text.chars().count();
                    }
                    output.push_str("\n\n");
                }
            }
            if output_truncated {
                output.push_str("\n[PDF text output capped at 100,000 characters.]\n");
            }

            Ok(ToolOutput::new(output))
        }
        Err(e) => {
            // Fall back to metadata only if text extraction fails
            Ok(ToolOutput::new(format!(
                "PDF: {} ({})\nCould not extract text: {}\nThis may be a scanned/image-based PDF.",
                file_path, size_str, e
            )))
        }
    }
}

/// Handle reading a PDF file when PDF support is not compiled in.
#[cfg(not(feature = "pdf"))]
fn handle_pdf_file(path: &Path, file_path: &str) -> Result<ToolOutput> {
    let metadata = std::fs::metadata(path)?;
    let file_size = metadata.len();

    if file_size > MAX_PDF_READ_BYTES {
        return Ok(ToolOutput::new(format!(
            "PDF: {file_path} ({:.1} MB)\nPDF exceeds the safe inspection limit of {} MB.",
            file_size as f64 / 1024.0 / 1024.0,
            MAX_PDF_READ_BYTES / (1024 * 1024)
        )));
    }

    let size_str = if file_size < 1024 {
        format!("{} bytes", file_size)
    } else if file_size < 1024 * 1024 {
        format!("{:.1} KB", file_size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", file_size as f64 / 1024.0 / 1024.0)
    };

    Ok(ToolOutput::new(format!(
        "PDF: {} ({})\nPDF text extraction is not available in this build. Rebuild with the `pdf` feature enabled to extract text.",
        file_path, size_str
    )))
}
