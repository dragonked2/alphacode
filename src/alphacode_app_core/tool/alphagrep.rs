use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::message::{ContentBlock, ToolCall};
use crate::alphacode_app_core::session::Session;
use crate::alphacode_app_core::storage;
use crate::alphacode_app_core::{logging, util};
use ::alphagrep::cli::{FindArgs, FullRegionMode, GrepArgs, OutlineArgs, SmartArgs};
use ::alphagrep::find::{FindResult, run_find};
use ::alphagrep::outline::run_outline;
use ::alphagrep::search::{GrepResult, run_grep};
use ::alphagrep::smart_dsl::{SmartQuery, parse_smart_query};
use ::alphagrep::smart_engine::{SmartResult, run_smart};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod args;
mod context;

use self::args::{
    build_find_args, build_grep_args, build_outline_args, build_smart_args_and_query,
    resolve_search_root, summarize_alphagrep_request,
};
use self::context::maybe_write_context_json;
use ::alphagrep::render::{
    render_find_output, render_grep_output, render_outline_output, render_smart_output,
};

#[derive(Debug, Deserialize)]
struct AlphaGrepInput {
    #[serde(default = "default_alphagrep_mode")]
    mode: String,
    // `pattern`/`search`/`q` accepted for common model variants.
    #[serde(
        default,
        alias = "pattern",
        alias = "search",
        alias = "q",
        alias = "text"
    )]
    query: Option<String>,
    // `file_path` accepted because agents frequently pass it instead of `file`.
    #[serde(default, alias = "file_path")]
    file: Option<String>,
    #[serde(default)]
    terms: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    regex: Option<bool>,
    #[serde(default)]
    path: Option<String>,
    // `include` accepted for legacy grep-tool calls aliased to alphagrep.
    #[serde(default, alias = "include")]
    glob: Option<String>,
    #[serde(rename = "type", default)]
    file_type: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    hidden: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    no_ignore: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    max_files: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    max_regions: Option<usize>,
    #[serde(default)]
    full_region: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    debug_plan: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    debug_score: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    paths_only: Option<bool>,
}

fn default_alphagrep_mode() -> String {
    "grep".to_string()
}

#[derive(Debug, Serialize, Default)]
struct AlphaGrepHarnessContext {
    version: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_regions: Vec<AlphaGrepKnownRegion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_files: Vec<AlphaGrepKnownFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_symbols: Vec<AlphaGrepKnownSymbol>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    focus_files: Vec<String>,
}

#[derive(Debug, Serialize)]
struct AlphaGrepKnownRegion {
    path: String,
    start_line: usize,
    end_line: usize,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct AlphaGrepKnownFile {
    path: String,
    structure_confidence: f32,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct AlphaGrepKnownSymbol {
    path: String,
    symbol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    structure_confidence: f32,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct RegionConfidenceProfile {
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
}

#[derive(Debug, Clone)]
struct PendingTraceRegion {
    path: String,
    kind: Option<&'static str>,
    start_line: usize,
    end_line: usize,
}

#[derive(Debug, Clone)]
struct ToolExposureObservation {
    tool: ToolCall,
    content: String,
    timestamp: Option<DateTime<Utc>>,
    message_index: usize,
}

#[derive(Debug, Clone, Copy)]
struct ExposureDescriptor {
    timestamp: Option<DateTime<Utc>>,
    message_index: usize,
    total_messages: usize,
    compaction_cutoff: Option<usize>,
}

pub struct AlphaGrepTool;

impl AlphaGrepTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for AlphaGrepTool {
    fn name(&self) -> &str {
        "alphagrep"
    }

    fn description(&self) -> &str {
        "Search code with alphagrep: grep (patterns), find (files), outline (structure), trace (callers). Use before reading files to locate targets. Supports regex and file type filtering."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "mode": {
                    "type": "string",
                    "enum": ["grep", "find", "outline", "trace"],
                    "description": "Mode: grep (default), find (file names), outline (one file; pass its path in `file`), trace (relationship DSL). In outline mode, `path` is only the search root, not the target file."
                },
                "query": {
                    "type": "string",
                    "description": "Search query. Required for grep (literal unless regex=true); optional ranking terms for find."
                },
                "file": {
                    "type": "string",
                    "description": "Single target file to inspect. Required for outline; pass the workspace-relative path here (for example, `src/lib.rs`). The `path` field is only the search root."
                },
                "terms": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Trace DSL terms, e.g. [\"subject:auth_status\", \"relation:rendered\"]. Not for grep/find; use query."
                },
                "regex": {
                    "type": "boolean",
                    "description": "In grep mode, treat query as a regex. Defaults to false (literal)."
                },
                "path": {
                    "type": "string",
                    "description": "Directory or file to search, relative to the workspace. Omit to search the whole workspace."
                },
                "glob": {
                    "type": "string",
                    "description": "Optional file glob filter such as **/*.rs. Omit to search everything."
                },
                "type": {
                    "type": "string",
                    "description": "Optional file type filter: a language/extension such as rs, py, js, ts, or md. This is not the mode — use `mode` for grep/find/outline/trace."
                },
                "max_files": {
                    "type": "integer",
                    "description": "Maximum number of files to return for find/trace-style modes."
                },
                "max_regions": {
                    "type": "integer",
                    "description": "Maximum number of matching regions to return."
                },
                "paths_only": {
                    "type": "boolean",
                    "description": "Return only matching paths instead of match excerpts where supported."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> super::ToolExecutionClass {
        super::ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let mut params: AlphaGrepInput = serde_json::from_value(input)?;
        // A model sometimes passes a mode name (`find`, `trace`) as the `type`
        // file-type filter — the two fields read alike and the schema is the
        // only guidance. `find`/`trace` are not languages, so the underlying
        // type filter rejects them with a bare "unknown file type". Recognise
        // the intent: adopt the mode and drop the bogus filter, instead of
        // failing a call whose meaning is unambiguous.
        let (redirected_mode, kept_type) =
            redirect_mode_from_file_type(&params.mode, params.file_type.as_deref());
        if let Some(mode) = redirected_mode {
            logging::warn(&format!(
                "alphagrep: interpreting file type {:?} as mode={mode}",
                params.file_type.as_deref().unwrap_or_default()
            ));
            params.mode = mode;
        }
        params.file_type = kept_type;
        if let Some(raw_type) = params.file_type.take() {
            let normalized = normalize_file_type_value(&raw_type);
            if normalized.as_deref() != Some(raw_type.trim()) {
                logging::warn(&format!(
                    "alphagrep normalized file type filter {:?} to {:?}",
                    raw_type, normalized
                ));
            }
            params.file_type = normalized;
        }
        // The search walks and reads files (and for trace/outline modes also
        // loads the session and reads more files), all of which is blocking
        // work with no async yield points. Offload it
        // to the blocking pool so we never stall a tokio worker thread. When it
        // ran inline, a single poll of this future executed the whole search to
        // completion, freezing the TUI's select! render/input loop, which made
        // the first cold-cache search feel like it "takes forever" with no
        // spinner and an unresponsive interrupt. This mirrors how the sibling
        // grep/glob/ls tools offload their work.
        tokio::task::spawn_blocking(move || run_alphagrep_blocking(&params, &ctx))
            .await
            .map_err(|err| anyhow::anyhow!("alphagrep task failed to join: {err}"))?
    }
}

/// When `type` holds a mode name rather than a language — `find`, `outline`,
/// `trace`, or `smart` — treat it as the mode the caller meant and drop the
/// bogus file-type filter. Only applies when the mode was not set explicitly
/// (i.e. left at its `grep` default), so an explicit `mode` is never
/// overridden. Returns `(mode_override, kept_file_type)`.
fn redirect_mode_from_file_type(
    mode: &str,
    file_type: Option<&str>,
) -> (Option<String>, Option<String>) {
    let Some(raw_type) = file_type else {
        return (None, None);
    };
    let lowered = raw_type.trim().to_ascii_lowercase();
    if mode == default_alphagrep_mode()
        && matches!(lowered.as_str(), "find" | "outline" | "trace" | "smart")
    {
        return (Some(lowered), None);
    }
    (None, Some(raw_type.to_string()))
}

/// Repair only punctuation that can be left behind when a model truncates or
/// leaks JSON delimiters into a scalar argument (for example, `rs}`). Do not
/// guess at arbitrary values: the underlying alphagrep library still validates
/// the resulting extension/filter.
fn normalize_file_type_value(raw: &str) -> Option<String> {
    let mut value = raw.trim().to_string();
    while !value.is_empty()
        && value
            .chars()
            .last()
            .is_some_and(|character| matches!(character, '}' | ']' | ',' | ';'))
    {
        value.pop();
        value = value.trim_end().to_string();
    }
    let value = value.strip_prefix('.').unwrap_or(&value).trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn run_alphagrep_blocking(params: &AlphaGrepInput, ctx: &ToolContext) -> Result<ToolOutput> {
    if ctx.working_dir.is_none() {
        let explicit_path = params.path.as_deref().or(params.file.as_deref());
        // Normalize first: a Windows-style absolute path like `C:\foo\bar`
        // or a UNC path is not detected by `Path::is_absolute` until the
        // backslashes are converted to forward slashes. Without this, a
        // session spawned without a working dir would reject any path
        // the agent supplied on Windows builds.
        let normalized = explicit_path.map(normalize_alphagrep_path_arg);
        if normalized
            .as_deref()
            .is_none_or(|path| !Path::new(path).is_absolute())
        {
            anyhow::bail!(
                "alphagrep requires a session working directory unless an absolute path is provided"
            );
        }
    }
    let context_path = maybe_write_context_json(params, ctx)?;
    let request = summarize_alphagrep_request(params, ctx, context_path.as_deref());
    let started_at = std::time::Instant::now();
    let outcome = execute_linked_alphagrep(params, ctx, context_path.as_deref());
    let elapsed_ms = started_at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;

    if let Some(path) = context_path {
        let _ = std::fs::remove_file(path);
    }

    match outcome {
        Ok(output) => {
            if elapsed_ms >= 2_000 {
                logging::warn(&format!(
                    "alphagrep slow mode={} elapsed_ms={} request={}",
                    params.mode, elapsed_ms, request
                ));
            }
            Ok(output)
        }
        Err(err) => {
            let detail = err.to_string();
            let detail = util::truncate_str(detail.trim(), 600);
            logging::warn(&format!(
                "alphagrep failure mode={} elapsed_ms={} request={} error={}",
                params.mode, elapsed_ms, request, detail
            ));
            Err(anyhow::anyhow!(
                "alphagrep {} failed after {}ms: {}",
                params.mode,
                elapsed_ms,
                err
            ))
        }
    }
}

fn execute_linked_alphagrep(
    params: &AlphaGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<ToolOutput> {
    let exact_file = exact_search_file_path(ctx, params.path.as_deref());
    match params.mode.as_str() {
        "grep" => {
            let args = build_grep_args(params, ctx)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = filter_grep_result_to_exact_file(
                run_grep(&root, &args).map_err(anyhow::Error::msg)?,
                exact_file.as_deref(),
            );
            Ok(
                ToolOutput::new(render_grep_output(&result, &args, params.max_regions))
                    .with_title("alphagrep grep"),
            )
        }
        "find" => {
            let args = build_find_args(params, ctx)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result =
                filter_find_result_to_exact_file(run_find(&root, &args), exact_file.as_deref());
            Ok(ToolOutput::new(render_find_output(&result, &args)).with_title("alphagrep find"))
        }
        "outline" => {
            let args = build_outline_args(params, ctx, context_json_path)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = run_outline(&root, &args).map_err(anyhow::Error::msg)?;
            Ok(ToolOutput::new(render_outline_output(&result)).with_title("alphagrep outline"))
        }
        "trace" | "smart" => {
            let (args, query) = build_smart_args_and_query(params, ctx, context_json_path)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = filter_smart_result_to_exact_file(
                run_smart(&root, &query, &args).map_err(anyhow::Error::msg)?,
                exact_file.as_deref(),
            );
            Ok(ToolOutput::new(render_smart_output(&result, &args))
                .with_title(format!("alphagrep {}", params.mode)))
        }
        _ => Err(anyhow::anyhow!(
            "Unsupported alphagrep mode: {}. Use grep, find, outline, or trace.",
            params.mode
        )),
    }
}

fn resolve_path_arg(ctx: &ToolContext, path: &str) -> PathBuf {
    ctx.resolve_path(Path::new(path))
}

/// Normalize a user-supplied path string before handing it to
/// `ctx.resolve_path` and the underlying search engine call.
///
/// This is the single most common source of alphagrep path bugs:
/// - the agent passes Windows backslashes (`foo\bar.rs`) or mixed
///   slashes (`src\foo/bar.rs`) and the resolver treats them as
///   relative to a sibling that does not exist;
/// - the agent passes a quoted path with stray whitespace;
/// - the path is an absolute Windows path on a Unix build (or vice
///   versa) and `Path::is_absolute` returns the wrong answer.
///
/// The fix is intentionally conservative: only strip control characters,
/// collapse repeated separators, and let the existing resolver do the
/// rest. We never silently re-root the path, so an absolute path on
/// the wrong platform still fails loudly (better than silently dropping
/// the search).
pub(crate) fn normalize_alphagrep_path_arg(path: &str) -> String {
    let trimmed = path
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'');
    if trimmed.is_empty() {
        return String::new();
    }
    // Convert any backslashes to forward slashes so a Windows-style path
    // like `C:\Users\me\foo.rs` becomes a portable `C:/Users/me/foo.rs`
    // before the resolver normalizes it. The resolver still honors
    // absolute paths and the current drive.
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_sep = false;
    for c in trimmed.chars() {
        let normalized = if c == '\\' { '/' } else { c };
        if normalized == '/' {
            if prev_sep {
                continue;
            }
            prev_sep = true;
        } else {
            prev_sep = false;
        }
        out.push(normalized);
    }
    out
}

fn exact_search_file_path(ctx: &ToolContext, path: Option<&str>) -> Option<String> {
    let path = path?;
    let normalized = normalize_alphagrep_path_arg(path);
    if normalized.is_empty() {
        return None;
    }
    let resolved = resolve_path_arg(ctx, &normalized);
    if !resolved.is_file() {
        return None;
    }
    resolved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

fn filter_grep_result_to_exact_file(
    mut result: GrepResult,
    exact_file: Option<&str>,
) -> GrepResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| {
        Path::new(&file.path)
            .file_name()
            .map(|name| name.to_string_lossy().as_ref() == exact_file)
            .unwrap_or(false)
    });
    result.total_files = result.files.len();
    result.total_matches = result.files.iter().map(|file| file.matches.len()).sum();
    result
}

fn filter_find_result_to_exact_file(
    mut result: FindResult,
    exact_file: Option<&str>,
) -> FindResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| {
        Path::new(&file.path)
            .file_name()
            .map(|name| name.to_string_lossy().as_ref() == exact_file)
            .unwrap_or(false)
    });
    result
}

fn filter_smart_result_to_exact_file(
    mut result: SmartResult,
    exact_file: Option<&str>,
) -> SmartResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| {
        Path::new(&file.path)
            .file_name()
            .map(|name| name.to_string_lossy().as_ref() == exact_file)
            .unwrap_or(false)
    });
    result.summary.total_files = result.files.len();
    result.summary.total_regions = result.files.iter().map(|file| file.regions.len()).sum();
    result.summary.best_file = result.files.first().map(|file| file.path.clone());
    result
}

fn normalized_alphagrep_glob(glob: Option<&str>) -> Option<&str> {
    let glob = glob?.trim();
    if glob.is_empty() {
        return None;
    }

    if is_match_all_glob(glob) {
        return None;
    }

    Some(glob)
}

fn normalized_alphagrep_glob_owned(glob: Option<&str>) -> Option<String> {
    normalized_alphagrep_glob(glob).map(ToOwned::to_owned)
}

fn is_match_all_glob(glob: &str) -> bool {
    matches!(glob, "*" | "**" | "**/*" | "./*" | "./**" | "./**/*")
}

#[cfg(test)]
mod tests {
    use super::{AlphaGrepTool, Tool, normalize_file_type_value, redirect_mode_from_file_type};

    #[test]
    fn a_mode_name_passed_as_the_type_filter_is_redirected_to_the_mode() {
        // `type:"find"` is a mode-name confusion, not a language.
        let redirected = redirect_mode_from_file_type("grep", Some("find"));
        assert_eq!(redirected, (Some("find".to_string()), None));
        // Case/whitespace variants and the other mode names are recognised too.
        assert_eq!(
            redirect_mode_from_file_type("grep", Some("  Trace ")),
            (Some("trace".to_string()), None)
        );
        // A real language filter is untouched.
        assert_eq!(
            redirect_mode_from_file_type("grep", Some("rust")),
            (None, Some("rust".to_string()))
        );
        // An explicit non-default mode wins; a stray `type` is left for the
        // normalizer rather than silently reinterpreting the request.
        assert_eq!(
            redirect_mode_from_file_type("find", Some("find")),
            (None, Some("find".to_string()))
        );
    }

    #[test]
    fn type_field_description_points_at_mode() {
        let schema = AlphaGrepTool::new().parameters_schema();
        let description = schema["properties"]["type"]["description"]
            .as_str()
            .expect("type description");
        assert!(description.contains("not the mode"), "{description}");
    }

    #[test]
    fn outline_schema_distinguishes_target_file_from_search_root() {
        let schema = AlphaGrepTool::new().parameters_schema();
        let mode = schema["properties"]["mode"]["description"]
            .as_str()
            .expect("mode description");
        let file = schema["properties"]["file"]["description"]
            .as_str()
            .expect("file description");

        assert!(mode.contains("pass its path in `file`"));
        assert!(mode.contains("`path` is only the search root"));
        assert!(file.contains("Required for outline"));
    }

    #[test]
    fn normalize_file_type_removes_only_obvious_json_delimiters() {
        assert_eq!(normalize_file_type_value("rs}"), Some("rs".to_string()));
        assert_eq!(normalize_file_type_value(".rs]"), Some("rs".to_string()));
        assert_eq!(normalize_file_type_value("  py,  "), Some("py".to_string()));
        assert_eq!(
            normalize_file_type_value("typescript"),
            Some("typescript".to_string())
        );
    }

    #[test]
    fn normalize_file_type_rejects_empty_values() {
        assert_eq!(normalize_file_type_value("   "), None);
        assert_eq!(normalize_file_type_value("}"), None);
    }
}
