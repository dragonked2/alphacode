//! External history.
use super::*;

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(super) struct ExternalCliSuggestionCandidate {
    pub(super) source: &'static str,
    pub(super) path: PathBuf,
    pub(super) modified: SystemTime,
    pub(super) session_id: Option<String>,
    pub(super) working_dir: Option<String>,
    pub(super) context: Option<String>,
}

/// How long a scan of the external-CLI session directories is reused before we
/// re-scan. The onboarding welcome screen animates a donut, so it redraws at
/// animation FPS and calls [`latest_external_cli_continuation_prompt`] multiple
/// times per frame. Scanning `~/.codex/sessions` / `~/.claude/projects` (reading
/// and JSON-parsing the newest transcripts) can cost hundreds of milliseconds
/// for users with large histories, which would otherwise make first-run
/// onboarding extremely laggy. A short TTL keeps the suggestion fresh while
/// reducing the cost to a single scan per window.
#[allow(dead_code)]
pub(super) const EXTERNAL_CLI_PROMPT_CACHE_TTL: std::time::Duration =
    std::time::Duration::from_secs(30);

#[allow(dead_code)]
pub(super) type ExternalCliPromptCache =
    std::sync::RwLock<Option<(Option<String>, std::time::Instant)>>;

#[allow(dead_code)]
pub(super) static EXTERNAL_CLI_PROMPT_CACHE: std::sync::LazyLock<ExternalCliPromptCache> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(None));

#[allow(dead_code)]
pub(crate) fn latest_external_cli_continuation_prompt() -> Option<String> {
    if let Ok(cache) = EXTERNAL_CLI_PROMPT_CACHE.read()
        && let Some((ref value, ref when)) = *cache
        && when.elapsed() < EXTERNAL_CLI_PROMPT_CACHE_TTL
    {
        return value.clone();
    }

    let value = latest_external_cli_continuation_prompt_uncached();

    if let Ok(mut cache) = EXTERNAL_CLI_PROMPT_CACHE.write() {
        *cache = Some((value.clone(), std::time::Instant::now()));
    }

    value
}

#[allow(dead_code)]
pub(crate) fn latest_external_cli_continuation_prompt_uncached() -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let mut candidates = Vec::new();
    candidates.extend(latest_jsonl_suggestion_candidates(
        &home.join(".codex/sessions"),
        "Codex",
        32,
    ));
    candidates.extend(latest_jsonl_suggestion_candidates(
        &home.join(".claude/projects"),
        "Claude Code",
        32,
    ));
    let candidate = candidates
        .into_iter()
        .max_by_key(|candidate| candidate.modified)?;
    let location = candidate
        .working_dir
        .as_deref()
        .map_or_else(String::new, |dir| {
            let label = Path::new(dir)
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(dir);
            format!(" in {label}")
        });
    let cwd = candidate
        .working_dir
        .as_deref()
        .map(|dir| format!(" cwd `{dir}`"))
        .unwrap_or_default();
    let session_id = candidate
        .session_id
        .as_deref()
        .map(|id| format!(" session `{id}`"))
        .unwrap_or_default();
    let context = candidate
        .context
        .as_deref()
        .map(|context| format!(": {}", compact_suggestion_text(context, 72)))
        .unwrap_or_default();
    Some(format!(
        "Continue the latest {source} session{location}. Transcript: `{path}`.{session_id}{cwd}{context}. Read that transcript if needed, summarize the current state, then continue from there.",
        source = candidate.source,
        path = candidate.path.display(),
    ))
}

#[allow(dead_code)]
pub(super) fn latest_jsonl_suggestion_candidates(
    root: &Path,
    source: &'static str,
    scan_limit: usize,
) -> Vec<ExternalCliSuggestionCandidate> {
    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_jsonl_suggestion_files(root, &mut files);
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files.truncate(scan_limit);
    files
        .into_iter()
        .filter_map(|(path, modified)| suggestion_candidate_from_jsonl(&path, source, modified))
        .collect()
}

#[allow(dead_code)]
pub(super) fn collect_jsonl_suggestion_files(root: &Path, files: &mut Vec<(PathBuf, SystemTime)>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            collect_jsonl_suggestion_files(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push((path, metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        }
    }
}

#[allow(dead_code)]
pub(super) fn suggestion_candidate_from_jsonl(
    path: &Path,
    source: &'static str,
    modified: SystemTime,
) -> Option<ExternalCliSuggestionCandidate> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut working_dir = None;
    let mut session_id = None;
    let mut last_user_text = None;
    let mut summary_text = None;
    for line in content.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if working_dir.is_none() {
            working_dir = value
                .get("cwd")
                .or_else(|| value.get("payload").and_then(|payload| payload.get("cwd")))
                .and_then(|value| value.as_str())
                .map(str::to_string);
        }
        if session_id.is_none() {
            session_id = value
                .get("sessionId")
                .or_else(|| value.get("session_id"))
                .or_else(|| {
                    value
                        .get("payload")
                        .and_then(|payload| payload.get("session_id"))
                })
                .or_else(|| value.get("payload").and_then(|payload| payload.get("id")))
                .and_then(|value| value.as_str())
                .map(str::to_string);
        }
        if summary_text.is_none() {
            summary_text = value
                .get("summary")
                .or_else(|| value.get("lastPrompt"))
                .or_else(|| {
                    value
                        .get("payload")
                        .and_then(|payload| payload.get("summary"))
                })
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string);
        }
        if jsonl_suggestion_role(&value) == Some("user")
            && let Some(text) = jsonl_suggestion_text(&value)
            && !text.trim().is_empty()
        {
            last_user_text = Some(text);
        }
    }
    if working_dir.is_none()
        && session_id.is_none()
        && last_user_text.is_none()
        && summary_text.is_none()
    {
        return None;
    }
    Some(ExternalCliSuggestionCandidate {
        source,
        path: path.to_path_buf(),
        modified,
        session_id,
        working_dir,
        context: last_user_text.or(summary_text),
    })
}

#[allow(dead_code)]
pub(super) fn jsonl_suggestion_role(value: &serde_json::Value) -> Option<&str> {
    value
        .get("message")
        .and_then(|message| message.get("role"))
        .or_else(|| value.get("role"))
        .or_else(|| value.get("payload").and_then(|payload| payload.get("role")))
        .or_else(|| value.get("type"))
        .and_then(|role| role.as_str())
}

#[allow(dead_code)]
pub(super) fn jsonl_suggestion_text(value: &serde_json::Value) -> Option<String> {
    let content = value
        .get("message")
        .and_then(|message| message.get("content"))
        .or_else(|| value.get("lastPrompt"))
        .or_else(|| value.get("content"))
        .or_else(|| {
            value
                .get("payload")
                .and_then(|payload| payload.get("content"))
        })?;
    if let Some(text) = content
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return Some(text.to_string());
    }
    let text = content
        .as_array()?
        .iter()
        .filter_map(|block| {
            block
                .get("text")
                .or_else(|| block.get("input_text"))
                .or_else(|| block.get("output_text"))
                .or_else(|| block.get("content"))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

#[allow(dead_code)]
pub(super) fn compact_suggestion_text(text: &str, max_chars: usize) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        return compact;
    }
    let mut truncated = compact
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}
