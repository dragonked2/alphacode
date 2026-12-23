//! Content search: the `grep` mode.
//!
//! The engine is intentionally self-contained: it walks the scoped file set with
//! [`crate::fsutil`] and matches each line with the [`regex`] crate instead of
//! shelling out to an external binary. That keeps results deterministic, works
//! on machines without ripgrep installed, and lets the caller receive plain
//! `String` errors that the agent tool can surface verbatim.
//!
//! The tree walk stays serial so the file order is deterministic, but reading
//! and scanning each file is independent work and runs on rayon's thread pool.
//! The results are re-assembled in walk order, so the output is identical to
//! the serial implementation's.

use crate::cli::GrepArgs;
use crate::fsutil::{self, SearchScope};
use rayon::prelude::*;
use regex::Regex;
use serde::Serialize;
use std::path::Path;

/// Match lines kept per file before elision kicks in.
pub const MAX_MATCH_LINES_PER_FILE: usize = 40;
/// Files with matches kept before the result set is called truncated.
pub const MAX_FILES_WITH_MATCHES: usize = 200;
/// Longest match line stored verbatim.
pub const MAX_MATCH_LINE_LENGTH: usize = 240;
/// Maximum pattern length accepted by the content search engine.
pub const MAX_GREP_PATTERN_CHARS: usize = 4_096;

/// One matching line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrepMatch {
    /// 1-based line number.
    pub line: usize,
    /// 1-based column of the first match on the line.
    pub column: usize,
    /// Trimmed line text.
    pub text: String,
}

/// All matches in one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrepFile {
    /// Search-root-relative path.
    pub path: String,
    /// Kept matches, capped at [`MAX_MATCH_LINES_PER_FILE`].
    pub matches: Vec<GrepMatch>,
    /// Matches dropped from `matches` because of the per-file cap.
    pub omitted: usize,
}

/// Result of a `grep` run.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GrepResult {
    /// Root the search ran under.
    pub root: String,
    /// Pattern as the caller supplied it.
    pub query: String,
    /// Whether the pattern was matched literally.
    pub literal: bool,
    /// Files with matches.
    pub files: Vec<GrepFile>,
    /// Number of files with matches.
    pub total_files: usize,
    /// Number of matching lines across all files.
    pub total_matches: usize,
    /// Matching lines not present in `files` because of caps.
    pub omitted_matches: usize,
    /// Whether the result limit omitted additional matching files.
    pub truncated: bool,
    /// Whether the configured walk limit omitted additional files.
    pub walk_truncated: bool,
    /// Directory entries that could not be read during traversal.
    pub walk_errors: usize,
    /// Files inspected.
    pub files_scanned: usize,
    /// Walked files skipped because they were unreadable, oversized, or binary.
    pub files_skipped: usize,
}

/// One file's scan outcome, produced independently by the parallel pass.
struct FileScan {
    /// Search-root-relative path.
    path: String,
    /// Kept matches, capped at [`MAX_MATCH_LINES_PER_FILE`].
    matches: Vec<GrepMatch>,
    /// Matches dropped from `matches` because of the per-file cap.
    omitted: usize,
    /// Matching lines in the file, including the ones dropped by the cap.
    total: usize,
}

/// Read one file and collect its matches, or `None` when the file is
/// unreadable, oversized, binary, or holds no match. The boolean reports
/// whether the file was successfully read, including when it has no matches.
fn scan_file(
    matcher: &Regex,
    literal: Option<&str>,
    file: &fsutil::WalkedFile,
) -> (Option<FileScan>, bool) {
    let Some(text) = fsutil::read_text(&file.absolute) else {
        return (None, false);
    };
    // Literal search without a line break in the needle can scan the whole
    // text with one memmem pass per occurrence instead of invoking the
    // regex engine once per line. Most files contain no match at all, and
    // for them this replaces a per-line loop with a single SIMD scan.
    if let Some(needle) = literal {
        return scan_literal(&text, needle, file);
    }
    let mut matches = Vec::new();
    let mut omitted = 0usize;
    let mut total = 0usize;
    for (index, line) in text.lines().enumerate() {
        let Some(found) = matcher.find(line) else {
            continue;
        };
        total += 1;
        if matches.len() < MAX_MATCH_LINES_PER_FILE {
            matches.push(GrepMatch {
                line: index + 1,
                // Regex offsets are UTF-8 byte positions. Report the column
                // in user-visible characters so non-ASCII text does not
                // shift every later match to the right.
                column: line[..found.start()].chars().count() + 1,
                text: clip_line(line),
            });
        } else {
            omitted += 1;
        }
    }
    if total == 0 {
        return (None, true);
    }
    (
        Some(FileScan {
            path: file.relative.clone(),
            matches,
            omitted,
            total,
        }),
        true,
    )
}

/// Literal counterpart of the regex line scan in [`scan_file`], producing
/// identical matches: one per matching line, first occurrence column,
/// `str::lines` semantics (a trailing `\r` is not part of the line).
/// Callers guarantee the needle contains no `\n` or `\r`, so an occurrence
/// never spans lines.
fn scan_literal(text: &str, needle: &str, file: &fsutil::WalkedFile) -> (Option<FileScan>, bool) {
    let mut matches = Vec::new();
    let mut omitted = 0usize;
    let mut total = 0usize;
    let mut search_from = 0usize;
    // Line bookkeeping advanced incrementally between counted matches, so
    // the whole scan stays linear instead of recounting newlines per hit.
    let mut counted_line_start = 0usize;
    let mut counted_line = 1usize;
    let mut current_line_end = 0usize;
    while let Some(relative) = text[search_from..].find(needle) {
        let pos = search_from + relative;
        if pos < current_line_end {
            // Another occurrence on a line that already counted: only the
            // first occurrence per line is reported.
            search_from = current_line_end;
            continue;
        }
        let line_start = text[..pos].rfind('\n').map_or(0, |index| index + 1);
        counted_line += text[counted_line_start..line_start].matches('\n').count();
        counted_line_start = line_start;
        let line_end = text[pos..]
            .find('\n')
            .map_or(text.len(), |index| pos + index);
        current_line_end = line_end;
        total += 1;
        if matches.len() < MAX_MATCH_LINES_PER_FILE {
            let line = text[line_start..line_end]
                .strip_suffix('\r')
                .unwrap_or(&text[line_start..line_end]);
            matches.push(GrepMatch {
                line: counted_line,
                column: text[line_start..pos].chars().count() + 1,
                text: clip_line(line),
            });
        } else {
            omitted += 1;
        }
        search_from = line_end;
    }
    if total == 0 {
        return (None, true);
    }
    (
        Some(FileScan {
            path: file.relative.clone(),
            matches,
            omitted,
            total,
        }),
        true,
    )
}

/// Search `root` for the pattern in `args`.
pub fn run_grep(root: &Path, args: &GrepArgs) -> Result<GrepResult, String> {
    if args.query.trim().is_empty() {
        return Err("grep requires a non-empty pattern".to_string());
    }
    if args.query.chars().take(MAX_GREP_PATTERN_CHARS + 1).count() > MAX_GREP_PATTERN_CHARS {
        return Err(format!(
            "grep patterns are limited to {MAX_GREP_PATTERN_CHARS} characters"
        ));
    }
    let query = args.query.clone();
    let pattern = if args.regex {
        query.clone()
    } else {
        regex::escape(&query)
    };
    let matcher =
        Regex::new(&pattern).map_err(|err| format!("invalid regex pattern {query:?}: {err}"))?;

    let scope = SearchScope::new(root)
        .with_glob(args.glob.as_deref())?
        .with_file_type(args.file_type.as_deref())?
        .with_flags(args.hidden, args.no_ignore);
    if !scope.root.exists() {
        return Err(format!(
            "search root {} does not exist",
            scope.root.display()
        ));
    }

    let mut result = GrepResult {
        root: scope.root.display().to_string(),
        query,
        literal: !args.regex,
        files: Vec::new(),
        total_files: 0,
        total_matches: 0,
        omitted_matches: 0,
        truncated: false,
        walk_truncated: false,
        walk_errors: 0,
        files_scanned: 0,
        files_skipped: 0,
    };

    // The walk stays serial so the file order is deterministic.
    let walk = fsutil::collect_files_with_status(&scope);
    let files = walk.files;
    result.walk_truncated = walk.truncated;
    result.walk_errors = walk.errors;

    // Reading and scanning each file is independent work, so it runs on rayon's
    // thread pool. `collect` keeps the walk order, and the re-assembly below
    // re-applies the caps in that same order, so the result is identical to the
    // serial implementation's.
    let literal =
        (!args.regex && !args.query.contains(['\n', '\r'])).then_some(args.query.as_str());
    let scans: Vec<(Option<FileScan>, bool)> = files
        .par_iter()
        .map(|file| scan_file(&matcher, literal, file))
        .collect();

    for (scan, read_ok) in scans {
        if read_ok {
            result.files_scanned += 1;
        } else {
            result.files_skipped += 1;
        }
        let Some(scan) = scan else { continue };
        // These are summary totals for every file the walk actually scanned,
        // including files omitted from the bounded result list. Keep the
        // visible payload capped, but do not make the summary depend on that
        // presentation cap.
        result.total_files += 1;
        result.total_matches += scan.total;
        if result.files.len() >= MAX_FILES_WITH_MATCHES {
            result.truncated = true;
            result.omitted_matches += scan.total;
            continue;
        }
        result.omitted_matches += scan.omitted;
        result.files.push(GrepFile {
            path: scan.path,
            matches: scan.matches,
            omitted: scan.omitted,
        });
    }
    Ok(result)
}

/// Trim a line's trailing whitespace and clip it to a readable width.
pub fn clip_line(line: &str) -> String {
    clip_to(line.trim_end(), MAX_MATCH_LINE_LENGTH)
}

/// Clip text to `limit` characters, appending an ellipsis when cut.
pub fn clip_to(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    if text.char_indices().nth(limit).is_none() {
        return text.to_string();
    }
    let end = text
        .char_indices()
        .nth(limit - 1)
        .map_or(0, |(index, _)| index);
    let mut clipped = String::with_capacity(end + '…'.len_utf8());
    clipped.push_str(&text[..end]);
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(query: &str) -> GrepArgs {
        GrepArgs {
            query: query.to_string(),
            regex: false,
            file_type: None,
            json: false,
            paths_only: false,
            hidden: false,
            no_ignore: true,
            path: None,
            glob: None,
        }
    }

    #[test]
    fn literal_search_finds_matches_with_line_numbers() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.rs"), "let alpha = 1;\nlet beta = 2;\n").expect("write");
        fs::write(dir.path().join("b.txt"), "alpha\n").expect("write");

        let result = run_grep(dir.path(), &args("alpha")).expect("grep");
        assert_eq!(result.total_matches, 2);
        assert_eq!(result.files.len(), 2);
        let a = result
            .files
            .iter()
            .find(|file| file.path == "a.rs")
            .expect("a");
        assert_eq!(a.matches[0].line, 1);
        assert_eq!(a.matches[0].column, 5);
    }

    #[test]
    fn literal_search_counts_one_match_per_line_with_crlf_and_unicode() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join("a.txt"),
            "héllo needle needle\r\nplain\r\nneedle at end",
        )
        .expect("write");
        let result = run_grep(dir.path(), &args("needle")).expect("grep");
        assert_eq!(result.total_matches, 2);
        let file = &result.files[0];
        assert_eq!(file.matches[0].line, 1);
        assert_eq!(file.matches[0].column, 7);
        assert_eq!(file.matches[0].text, "héllo needle needle");
        assert_eq!(file.matches[1].line, 3);
        assert_eq!(file.matches[1].column, 1);
    }

    #[test]
    fn literal_search_omitted_counts_past_per_file_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let body = "needle\n".repeat(MAX_MATCH_LINES_PER_FILE + 5);
        fs::write(dir.path().join("a.txt"), body).expect("write");
        let result = run_grep(dir.path(), &args("needle")).expect("grep");
        assert_eq!(result.total_matches, MAX_MATCH_LINES_PER_FILE + 5);
        assert_eq!(result.files[0].matches.len(), MAX_MATCH_LINES_PER_FILE);
        assert_eq!(result.files[0].omitted, 5);
        assert_eq!(
            result.files[0].matches[MAX_MATCH_LINES_PER_FILE - 1].line,
            MAX_MATCH_LINES_PER_FILE
        );
    }

    #[test]
    fn literal_search_does_not_treat_patterns_as_regex() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.rs"), "a.b\naxb\n").expect("write");

        let result = run_grep(dir.path(), &args("a.b")).expect("grep");
        assert_eq!(result.total_matches, 1);
    }

    #[test]
    fn invalid_regex_reports_the_pattern() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut regex_args = args("(");
        regex_args.regex = true;
        let error = run_grep(dir.path(), &regex_args).expect_err("should fail");
        assert!(error.contains("invalid regex pattern"));
    }

    #[test]
    fn type_and_glob_filters_narrow_the_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir(dir.path().join("src")).expect("mkdir");
        fs::write(dir.path().join("src/a.rs"), "needle\n").expect("write");
        fs::write(dir.path().join("src/a.py"), "needle\n").expect("write");

        let mut rust_args = args("needle");
        rust_args.file_type = Some("rs".to_string());
        let result = run_grep(dir.path(), &rust_args).expect("grep");
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, "src/a.rs");
    }

    #[test]
    fn missing_root_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("nope");
        let error = run_grep(&missing, &args("x")).expect_err("should fail");
        assert!(error.contains("does not exist"));
    }
}
