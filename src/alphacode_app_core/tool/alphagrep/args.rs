use super::*;

struct ResolvedSearchScope {
    root: Option<String>,
    glob: Option<String>,
}

const MAX_FIND_RETURNED_FILES: usize = 200;
const MAX_TRACE_RETURNED_FILES: usize = 200;
const MAX_TRACE_RETURNED_REGIONS: usize = 256;

fn resolved_search_scope(
    ctx: &ToolContext,
    path: Option<&str>,
    file: Option<&str>,
    glob: Option<&str>,
) -> Result<ResolvedSearchScope> {
    // `file` scopes grep/find to one exact file when `path` is absent.
    let path = path.or(file);
    let Some(path) = path else {
        return Ok(ResolvedSearchScope {
            root: None,
            glob: normalized_alphagrep_glob_owned(glob),
        });
    };

    let resolved = resolve_path_arg(ctx, path);
    if resolved.is_file() {
        let file_name = resolved
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let requested_glob = normalized_alphagrep_glob_owned(glob);
        let effective_glob = match (&file_name, requested_glob) {
            (Some(file_name), Some(requested_glob)) if !requested_glob.starts_with('!') => {
                if !glob_matches_file_name(&requested_glob, file_name)? {
                    return Err(anyhow::anyhow!(
                        "alphagrep glob '{requested_glob}' does not match the explicitly selected file '{file_name}'"
                    ));
                }
                Some(file_name.clone())
            }
            (Some(_), Some(requested_glob)) => Some(requested_glob),
            (Some(file_name), None) => Some(file_name.clone()),
            (None, requested_glob) => requested_glob,
        };
        let root = resolved
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string();
        return Ok(ResolvedSearchScope {
            root: Some(root),
            glob: effective_glob,
        });
    }

    Ok(ResolvedSearchScope {
        root: Some(resolved.display().to_string()),
        glob: normalized_alphagrep_glob_owned(glob),
    })
}

fn glob_matches_file_name(glob: &str, file_name: &str) -> Result<bool> {
    let matcher = ::alphagrep::fsutil::PathGlob::new(glob).map_err(anyhow::Error::msg)?;
    Ok(matcher.is_match(file_name, file_name))
}

pub(super) fn build_grep_args(params: &AlphaGrepInput, ctx: &ToolContext) -> Result<GrepArgs> {
    let query = params
        .query
        .as_deref()
        .filter(|q| !q.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "alphagrep grep requires 'query' (or 'pattern'). Example: {{\"mode\":\"grep\",\"query\":\"TODO\",\"path\":\"src\"}}. Use mode=\"find\" to search by file name."
            )
        })?;
    anyhow::ensure!(
        query
            .chars()
            .take(::alphagrep::search::MAX_GREP_PATTERN_CHARS + 1)
            .count()
            <= ::alphagrep::search::MAX_GREP_PATTERN_CHARS,
        "alphagrep grep patterns are limited to {} characters",
        ::alphagrep::search::MAX_GREP_PATTERN_CHARS
    );
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    )?;
    Ok(GrepArgs {
        query: query.to_string(),
        regex: params.regex.unwrap_or(false),
        file_type: params.file_type.clone(),
        json: false,
        paths_only: params.paths_only.unwrap_or(false),
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        path: scope.root,
        glob: scope.glob,
    })
}

pub(super) fn build_find_args(params: &AlphaGrepInput, ctx: &ToolContext) -> Result<FindArgs> {
    let query = params.query.as_deref().unwrap_or_default();
    anyhow::ensure!(
        query
            .chars()
            .take(::alphagrep::find::MAX_FIND_QUERY_CHARS + 1)
            .count()
            <= ::alphagrep::find::MAX_FIND_QUERY_CHARS,
        "alphagrep find queries are limited to {} characters",
        ::alphagrep::find::MAX_FIND_QUERY_CHARS
    );
    let mut query_words = query.split_whitespace();
    let query_parts = query_words
        .by_ref()
        .take(::alphagrep::find::MAX_FIND_QUERY_TERMS)
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    anyhow::ensure!(
        query_words.next().is_none(),
        "alphagrep find accepts at most {} query terms",
        ::alphagrep::find::MAX_FIND_QUERY_TERMS
    );
    anyhow::ensure!(
        query_parts
            .iter()
            .all(|term| term.chars().count() <= ::alphagrep::find::MAX_FIND_TERM_CHARS),
        "alphagrep find terms are limited to {} characters",
        ::alphagrep::find::MAX_FIND_TERM_CHARS
    );
    if query.trim().is_empty()
        && params.path.as_deref().is_none_or(str::is_empty)
        && params.file.as_deref().is_none_or(str::is_empty)
        && normalized_alphagrep_glob(params.glob.as_deref()).is_none()
        && params.file_type.as_deref().is_none_or(str::is_empty)
    {
        return Err(anyhow::anyhow!(
            "alphagrep find requires 'query' unless path, glob, or type narrows the search"
        ));
    }
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    )?;
    Ok(FindArgs {
        query_parts,
        file_type: params.file_type.clone(),
        json: false,
        paths_only: params.paths_only.unwrap_or(false),
        debug_score: params.debug_score.unwrap_or(false),
        max_files: {
            let max_files = params.max_files.unwrap_or(10);
            anyhow::ensure!(
                max_files <= MAX_FIND_RETURNED_FILES,
                "alphagrep find max_files is limited to {MAX_FIND_RETURNED_FILES}"
            );
            max_files
        },
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        path: scope.root,
        glob: scope.glob,
    })
}

pub(super) fn build_outline_args(
    params: &AlphaGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<OutlineArgs> {
    // Agents sometimes point `path` at the file itself, either instead of or
    // in addition to `file`. Treat a file-valued `path` as the outline target
    // so the file argument is not joined onto it (for example,
    // ".../todo.rs/.../todo.rs").
    if let Some(path) = params.path.as_deref() {
        let resolved = resolve_path_arg(ctx, path);
        if resolved.is_file() {
            return Ok(OutlineArgs {
                file: resolved.display().to_string(),
                json: false,
                max_items: None,
                path: None,
                context_json: context_json_path.map(|path| path.display().to_string()),
            });
        }
    }

    let file = outline_file_arg(params)?;
    Ok(OutlineArgs {
        file,
        json: false,
        max_items: None,
        path: resolved_root_string(ctx, params.path.as_deref()),
        context_json: context_json_path.map(|path| path.display().to_string()),
    })
}

pub(super) fn build_smart_args_and_query(
    params: &AlphaGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<(SmartArgs, SmartQuery)> {
    let terms = trace_or_smart_terms_owned(params)?;
    let query = parse_smart_query(&terms).map_err(|err| {
        anyhow::anyhow!(
            "{}\n\ntrace queries use a small DSL. Example:\n  alphagrep trace subject:auth_status relation:rendered support:ui",
            err
        )
    })?;
    let scope = resolved_search_scope(
        ctx,
        params.path.as_deref(),
        params.file.as_deref(),
        params.glob.as_deref(),
    )?;

    let args = SmartArgs {
        terms,
        json: false,
        max_files: {
            let max_files = params.max_files.unwrap_or(5);
            anyhow::ensure!(
                max_files <= MAX_TRACE_RETURNED_FILES,
                "alphagrep trace max_files is limited to {MAX_TRACE_RETURNED_FILES}"
            );
            max_files
        },
        max_regions: {
            let max_regions = params.max_regions.unwrap_or(6);
            anyhow::ensure!(
                max_regions <= MAX_TRACE_RETURNED_REGIONS,
                "alphagrep trace max_regions is limited to {MAX_TRACE_RETURNED_REGIONS}"
            );
            max_regions
        },
        full_region: parse_full_region_mode(params.full_region.as_deref())?,
        debug_plan: params.debug_plan.unwrap_or(false),
        debug_score: params.debug_score.unwrap_or(false),
        paths_only: params.paths_only.unwrap_or(false),
        path: scope.root,
        file_type: params.file_type.clone(),
        glob: scope.glob,
        hidden: params.hidden.unwrap_or(false),
        no_ignore: params.no_ignore.unwrap_or(false),
        context_json: context_json_path.map(|path| path.display().to_string()),
    };

    Ok((args, query))
}

pub(super) fn trace_or_smart_terms_owned(params: &AlphaGrepInput) -> Result<Vec<String>> {
    if let Some(terms) = params.terms.as_ref().filter(|terms| !terms.is_empty()) {
        anyhow::ensure!(
            terms.len() <= ::alphagrep::find::MAX_FIND_QUERY_TERMS,
            "alphagrep {} accepts at most {} terms",
            params.mode,
            ::alphagrep::find::MAX_FIND_QUERY_TERMS
        );
        anyhow::ensure!(
            terms.iter().all(|term| {
                term.chars()
                    .take(::alphagrep::find::MAX_FIND_TERM_CHARS + 1)
                    .count()
                    <= ::alphagrep::find::MAX_FIND_TERM_CHARS
            }),
            "alphagrep {} terms are limited to {} characters each",
            params.mode,
            ::alphagrep::find::MAX_FIND_TERM_CHARS
        );
        return Ok(terms.clone());
    }

    if params.mode == "smart"
        && let Some(query) = params.query.as_deref()
    {
        anyhow::ensure!(
            query
                .chars()
                .take(::alphagrep::find::MAX_FIND_QUERY_CHARS + 1)
                .count()
                <= ::alphagrep::find::MAX_FIND_QUERY_CHARS,
            "alphagrep smart queries are limited to {} characters",
            ::alphagrep::find::MAX_FIND_QUERY_CHARS
        );
        let mut words = query.split_whitespace();
        let split_terms: Vec<String> = words
            .by_ref()
            .take(::alphagrep::find::MAX_FIND_QUERY_TERMS)
            .map(ToOwned::to_owned)
            .collect();
        anyhow::ensure!(
            words.next().is_none(),
            "alphagrep smart accepts at most {} query terms",
            ::alphagrep::find::MAX_FIND_QUERY_TERMS
        );
        anyhow::ensure!(
            split_terms.iter().all(|term| {
                term.chars()
                    .take(::alphagrep::find::MAX_FIND_TERM_CHARS + 1)
                    .count()
                    <= ::alphagrep::find::MAX_FIND_TERM_CHARS
            }),
            "alphagrep smart terms are limited to {} characters each",
            ::alphagrep::find::MAX_FIND_TERM_CHARS
        );
        if !split_terms.is_empty() {
            return Ok(split_terms);
        }
    }

    let field_hint = if params.mode == "smart" {
        "non-empty 'terms' or 'query'"
    } else {
        "non-empty 'terms'"
    };

    Err(anyhow::anyhow!(
        "alphagrep {} requires {}",
        params.mode,
        field_hint
    ))
}

fn outline_file_arg(params: &AlphaGrepInput) -> Result<String> {
    params
        .file
        .clone()
        .or_else(|| params.query.clone())
        .or_else(|| {
            params
                .terms
                .as_ref()
                .and_then(|terms| terms.first().cloned())
        })
        .ok_or_else(|| {
            anyhow::anyhow!("alphagrep outline requires 'file' (or legacy 'query' / first term)")
        })
}

fn parse_full_region_mode(value: Option<&str>) -> Result<FullRegionMode> {
    match value.unwrap_or("auto").trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(FullRegionMode::Auto),
        "always" => Ok(FullRegionMode::Always),
        "never" => Ok(FullRegionMode::Never),
        other => Err(anyhow::anyhow!(
            "alphagrep trace full_region must be one of: auto, always, never; got {other}"
        )),
    }
}

fn resolved_root_string(ctx: &ToolContext, path: Option<&str>) -> Option<String> {
    path.map(|path| resolve_path_arg(ctx, path).display().to_string())
}

pub(super) fn resolve_search_root(ctx: &ToolContext, path: Option<&str>) -> Result<PathBuf> {
    path.map(PathBuf::from)
        .or_else(|| ctx.working_dir.clone())
        .ok_or_else(|| anyhow::anyhow!("alphagrep requires a session working directory"))
}

pub(super) fn summarize_alphagrep_request(
    params: &AlphaGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> String {
    let mut parts = vec![format!("mode={}", params.mode)];
    if let Some(query) = params.query.as_deref() {
        parts.push(format!("query={}", safe_summary_field(query, 80)));
    }
    if let Some(file) = params.file.as_deref() {
        parts.push(format!("file={}", safe_summary_field(file, 80)));
    }
    if let Some(terms) = params.terms.as_ref() {
        let mut summary = terms
            .iter()
            .take(3)
            .map(|term| safe_summary_field(term, 24))
            .collect::<Vec<_>>()
            .join(" ");
        if terms.len() > 3 {
            summary.push_str(" …");
        }
        parts.push(format!("terms={summary}"));
    }
    if let Some(path) = resolved_root_string(ctx, params.path.as_deref()) {
        parts.push(format!("root={}", safe_summary_field(&path, 80)));
    }
    if let Some(glob) = normalized_alphagrep_glob(params.glob.as_deref()) {
        parts.push(format!("glob={}", safe_summary_field(glob, 80)));
    }
    if let Some(file_type) = params.file_type.as_deref() {
        parts.push(format!("type={}", safe_summary_field(file_type, 80)));
    }
    if params.paths_only.unwrap_or(false) {
        parts.push("paths_only=true".to_string());
    }
    if context_json_path.is_some() {
        parts.push("context_json=true".to_string());
    }
    parts.join(" ")
}

fn safe_summary_field(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let mut result = chars
        .by_ref()
        .take(max_chars)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}
