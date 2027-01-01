use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Map provider-side tool names to the canonical lowercase name used across
/// the TUI. This mirrors `alphacode_tool_types::resolve_tool_name` (plus the
/// Anthropic OAuth PascalCase aliases) so surfaces show one friendly name even
/// for nested `batch` subcalls that bypass the provider-side reverse map.
///
/// One intentional divergence: the core registry maps `grep`/`file_grep`/`Grep`
/// to `alphagrep` (the runtime replacement), but the display layer keeps them
/// as `grep` so summary arms for both the legacy `grep` schema (`pattern`/`path`)
/// and `alphagrep` (query/mode) stay distinguishable.
pub fn canonical_tool_name(name: &str) -> &str {
    match name {
        "communicate" => "swarm",
        "task" | "task_runner" | "Agent" => "subagent",
        "launch" => "open",
        "shell" | "shell_exec" | "Bash" => "bash",
        "Read" | "read_file" | "file_read" => "read",
        "Write" | "write_file" | "file_write" => "write",
        "Edit" | "edit_file" | "file_edit" => "edit",
        "MultiEdit" => "multiedit",
        "Patch" => "patch",
        "ApplyPatch" => "apply_patch",
        "Glob" | "file_glob" => "glob",
        "Grep" | "file_grep" => "grep",
        "todo_read" | "todo_write" | "todoread" | "todowrite" | "todos" => "todo",
        "skill" | "Skill" => "skill_manage",
        "ScheduleWakeup" => "schedule",
        other => other,
    }
}

/// Map provider-side tool names to the label shown on tool rows. Delegates to
/// [`canonical_tool_name`] so the two tables can never drift apart.
pub fn resolve_display_tool_name(name: &str) -> &str {
    canonical_tool_name(name)
}

pub fn is_edit_tool_name(name: &str) -> bool {
    matches!(
        canonical_tool_name(name),
        "write" | "edit" | "multiedit" | "patch" | "apply_patch"
    )
}

fn display_prefix_by_width(s: &str, max_width: usize) -> &str {
    if max_width == 0 {
        return "";
    }
    // Fast path: ASCII strings are width-equal to byte length
    if s.is_ascii() {
        let end = max_width.min(s.len());
        return &s[..end];
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, grapheme) in s.grapheme_indices(true) {
        let cw = grapheme.width();
        if used + cw > max_width {
            break;
        }
        used += cw;
        end = idx + grapheme.len();
    }
    &s[..end]
}

fn display_suffix_by_width(s: &str, max_width: usize) -> &str {
    if max_width == 0 {
        return "";
    }
    // Fast path: ASCII strings are width-equal to byte length
    if s.is_ascii() {
        let start = s.len().saturating_sub(max_width);
        return &s[start..];
    }
    let mut used = 0usize;
    let mut start = s.len();
    for (idx, grapheme) in s.grapheme_indices(true).rev() {
        let cw = grapheme.width();
        if used + cw > max_width {
            break;
        }
        used += cw;
        start = idx;
    }
    &s[start..]
}

pub fn truncate_middle_display(s: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let remaining = max_width.saturating_sub(1);
    let head = remaining / 2 + remaining % 2;
    let tail = remaining / 2;
    let prefix = display_prefix_by_width(s, head);
    let suffix = display_suffix_by_width(s, tail);
    let mut result = String::with_capacity(prefix.len() + 1 + suffix.len());
    result.push_str(prefix);
    result.push('…');
    result.push_str(suffix);
    result
}

/// Truncate from the right, keeping the head of the message.
pub fn truncate_tail_display(s: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let head = display_prefix_by_width(s, max_width.saturating_sub(1));
    format!("{}…", head.trim_end())
}

/// Truncate from the left, keeping the tail of the message.
pub fn truncate_head_display(s: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let tail = display_suffix_by_width(s, max_width.saturating_sub(1));
    format!("…{}", tail)
}

fn normalize_backticked_identifier(text: &str) -> String {
    text.replace('`', "").trim().to_string()
}

fn strip_leading_tool_label(line: &str) -> Option<&str> {
    line.strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
        .filter(|(label, _)| !label.is_empty())
        .map(|(_, rest)| rest)
}

fn strip_error_prefix(line: &str) -> Option<&str> {
    ["Error:", "Failed:"].into_iter().find_map(|prefix| {
        let head = line.get(..prefix.len())?;
        head.eq_ignore_ascii_case(prefix)
            .then(|| line[prefix.len()..].trim())
    })
}

enum ToolError<'a> {
    Message(&'a str),
    Status(&'a str),
    ExitCode(i32),
}

fn tool_error(content: &str) -> Option<ToolError<'_>> {
    let mut first_line = content.trim_start().lines().next().unwrap_or_default();
    while let Some(rest) = strip_leading_tool_label(first_line) {
        first_line = rest.trim_start();
    }
    // Session search embeds verbatim tool results in its report. A historical
    // error inside a matched snippet is neither an error nor an exit status
    // from the current search.
    if first_line
        .strip_prefix("## Found ")
        .and_then(|rest| rest.split_once(" results for '"))
        .is_some_and(|(count, _)| count.parse::<usize>().is_ok())
        || first_line.starts_with("No results found for '")
    {
        return None;
    }

    for raw_line in content.lines() {
        let mut line = raw_line.trim();
        // Tool timing and tool identity may both wrap the same error, and the
        // remote transport can add an Error prefix around that wrapped line.
        let mut detail = None;
        loop {
            if let Some(rest) = strip_error_prefix(line) {
                line = rest;
                detail = Some(rest);
            } else if let Some(rest) = strip_leading_tool_label(line) {
                line = rest.trim_start();
            } else {
                break;
            }
        }
        if let Some(detail) = detail {
            return Some(ToolError::Message(detail));
        }
        if let Some(rest) = line.strip_prefix('✗') {
            return Some(ToolError::Message(rest.trim()));
        }
        if line.contains("Compile terminated by signal")
            || line.eq_ignore_ascii_case("Status: failed")
            || line.eq_ignore_ascii_case("failed to start")
            || line.eq_ignore_ascii_case("terminated")
        {
            return Some(ToolError::Status(line));
        }
        let exit_code = line.strip_prefix("Exit code:").or_else(|| {
            line.strip_prefix("--- Command finished with exit code:")
                .and_then(|rest| rest.strip_suffix(" ---"))
        });
        if let Some(exit_code) = exit_code
            && let Ok(code) = exit_code.trim().parse::<i32>()
            && code != 0
        {
            return Some(ToolError::ExitCode(code));
        }
    }
    None
}

pub fn concise_tool_error_summary(content: &str) -> Option<String> {
    // Prefer the actionable final exception over a generic process verdict.
    let error = tool_error(content)?;
    if let ToolError::Message(detail) = &error {
        // Keep authorization failures readable without exposing raw credentials.
        if detail.starts_with("no engagement scope is installed for this session") {
            return Some("No engagement scope for this session".to_string());
        }
        if detail.starts_with("authorize requires the operator-issued") {
            return Some("Operator authorization required".to_string());
        }
    }
    if let Some(cause) = content.lines().rev().find(|line| {
        [
            "FileNotFoundError:",
            "PermissionError:",
            "ModuleNotFoundError:",
            "SyntaxError:",
        ]
        .iter()
        .any(|prefix| line.trim_start().starts_with(prefix))
    }) {
        return Some(cause.trim().to_string());
    }
    let detail = match error {
        ToolError::Message(detail) => detail,
        ToolError::Status(status) => return Some(truncate_tail_display(status, 80)),
        ToolError::ExitCode(code) => return Some(format!("exit {code}")),
    };
    if detail.is_empty() {
        return Some("failed".to_string());
    }
    if let Some(code) = detail.strip_prefix("Command exited with status ") {
        return Some(format!("exit {code}"));
    }
    if detail.starts_with("This command is held for justification") {
        // A held command is actionable, not a dead end. Without this the row
        // fell through to the 80-char tail of the explanation ("... destroy or
        // overwrite /tmp/foo — outside the working directory."), which reads as
        // an unexplained wall instead of "re-issue this with a justification".
        return Some("held for justification - re-issue with a substantive justification (first attempt when mission authorizes evidence)".to_string());
    }
    if detail.starts_with("This command is blocked because") {
        return Some("blocked: protected path · inspect the target before retrying".to_string());
    }
    // The classification prefix is useful in full diagnostics, but must not
    // consume the collapsed row's budget before the actual exception.
    let detail = if detail.starts_with("[eval-error:") {
        detail.split_once("] ").map_or(detail, |(_, cause)| cause)
    } else {
        detail
    };
    if let Some(rest) = detail.strip_prefix("Browser bridge action '")
        && let Some((action, cause)) = rest.split_once("' failed: ")
    {
        let cause = cause.strip_prefix("Error: ").unwrap_or(cause);
        let cause = cause.strip_prefix("Evaluate error: ").unwrap_or(cause);
        return Some(format!("{}: {}", action, truncate_tail_display(cause, 80)));
    }
    if let Some(rest) = detail.strip_prefix("Unsupported browser action: ") {
        let rest = rest.split(" Valid actions:").next().unwrap_or(rest);
        if let Some((action, suggestions)) = rest.split_once(". Did you mean ")
            && let Some(suggestion) = suggestions.split([',', '?']).next()
            && !suggestion.is_empty()
        {
            return Some(truncate_tail_display(
                &format!("unsupported action {action} · use {suggestion}"),
                120,
            ));
        }
        return Some(truncate_tail_display(
            &format!("unsupported action {rest}"),
            120,
        ));
    }
    if let Some(field) = detail.strip_prefix("missing field ") {
        return Some(format!(
            "invalid input: missing {}",
            normalize_backticked_identifier(field)
        ));
    }
    if detail.starts_with("invalid type") || detail.starts_with("unknown variant") {
        return Some(format!(
            "invalid input: {}",
            truncate_tail_display(detail, 80)
        ));
    }
    if detail.contains("source metadata") && detail.contains("was for") {
        return Some("build source changed before reload".to_string());
    }
    if detail.starts_with("Refusing to publish") {
        return Some("reload refused: rebuild against current source".to_string());
    }
    if let Some(rest) = detail.strip_prefix("Unknown tool:") {
        let (name, suggestion) = match rest.split_once("Did you mean:") {
            Some((name, suggestion)) => (name, Some(suggestion)),
            None => (rest, None),
        };
        let name = name.trim().trim_end_matches('.').trim();
        let first_suggestion = suggestion
            .and_then(|s| s.split(" Available tools").next())
            .and_then(|s| s.split(',').next())
            .map(|s| s.trim().trim_end_matches('?').trim())
            .filter(|s| !s.is_empty());
        return Some(match first_suggestion {
            Some(first) => format!("unknown tool '{name}' — did you mean '{first}'?"),
            None => format!("unknown tool '{name}'"),
        });
    }
    if detail.starts_with("Refusing to run") {
        let tool_name = detail.split('`').nth(1).unwrap_or("");
        let attempts = detail
            .split_once("already failed")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .filter(|count| count.chars().all(|c| c.is_ascii_digit()));
        return Some(match (tool_name, attempts) {
            ("", Some(count)) => format!("refused: identical call failed {count}×"),
            (name, Some(count)) => format!("refused: '{name}' failed {count}×"),
            (_, None) => "refused: identical call already failed".to_string(),
        });
    }
    Some(format!("error: {}", truncate_tail_display(detail, 80)))
}

#[test]
fn classified_browser_failure_summary_keeps_the_actual_exception() {
    let summary = concise_tool_error_summary(
        "Error: [eval-error: runtime] Browser bridge action 'evaluate' failed: Error: Evaluate error: TypeError: missing value\n\nHint: Inspect the tab.",
    )
    .expect("failure summary");
    assert_eq!(summary, "evaluate: TypeError: missing value");
}

pub fn tool_output_looks_failed(content: &str) -> bool {
    tool_error(content).is_some()
}

#[test]
fn failure_summary_prefers_python_cause() {
    let output = "Error: Command exited with status 1\n\nTraceback (most recent call last):\n  File \"test.py\", line 5\nFileNotFoundError: [Errno 2] No such file or directory: '/c/Users/me/list.txt'\n\nExit code: 1";
    let summary = concise_tool_error_summary(output).unwrap();
    assert!(summary.starts_with("FileNotFoundError:"));
    assert!(summary.contains("/c/Users/me/list.txt"));
    assert_eq!(
        concise_tool_error_summary("Error: Command exited with status 1").as_deref(),
        Some("exit 1")
    );
}

#[test]
fn failure_summary_names_the_destructive_gate_hold() {
    // Held for justification: the row must say what to do, not tail the
    // explanation. Both the bare error and the tool-labeled form the renderer
    // sees are covered.
    let held = "Error: This command is held for justification before it runs: it would \
                destroy or overwrite /tmp/scratch/alphacode-target — outside the working \
                directory.\n\n[risk] targeted destructive command\n\nHeld command: `rm -rf /tmp/scratch/alphacode-target`";
    let summary = concise_tool_error_summary(held).unwrap();
    assert!(summary.starts_with("held for justification"), "{summary}");
    assert!(summary.contains("re-issue"), "{summary}");

    // The sibling denial keeps its own wording.
    assert_eq!(
        concise_tool_error_summary(
            "Error: This command is blocked because it would destroy a protected path"
        )
        .as_deref(),
        Some("blocked: protected path · inspect the target before retrying")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_edit_tool_names() {
        assert_eq!(canonical_tool_name("ApplyPatch"), "apply_patch");
        assert!(is_edit_tool_name("MultiEdit"));
        assert!(!is_edit_tool_name("read"));
    }

    #[test]
    fn resolves_display_names_for_oauth_pascal_case_aliases() {
        // Nested batch subcalls bypass the provider-side reverse map, so the
        // display layer must normalize the same PascalCase aliases the core
        // registry handles (issue #486 family).
        assert_eq!(resolve_display_tool_name("Read"), "read");
        assert_eq!(resolve_display_tool_name("Write"), "write");
        assert_eq!(resolve_display_tool_name("Edit"), "edit");
        assert_eq!(resolve_display_tool_name("Bash"), "bash");
        assert_eq!(resolve_display_tool_name("Grep"), "grep");
        assert_eq!(resolve_display_tool_name("Glob"), "glob");
        assert_eq!(resolve_display_tool_name("Agent"), "subagent");
        assert_eq!(resolve_display_tool_name("ScheduleWakeup"), "schedule");
        assert_eq!(resolve_display_tool_name("file_read"), "read");
        assert_eq!(resolve_display_tool_name("read_file"), "read");
        assert_eq!(resolve_display_tool_name("launch"), "open");
        assert_eq!(resolve_display_tool_name("shell"), "bash");
        assert_eq!(resolve_display_tool_name("todos"), "todo");
        assert_eq!(resolve_display_tool_name("Skill"), "skill_manage");
        assert_eq!(resolve_display_tool_name("skill"), "skill_manage");
    }

    #[test]
    fn display_name_stays_in_sync_with_canonical_name() {
        // The display label delegates to the canonical table; spot-check a few
        // provider-side spellings across both layers.
        for name in ["Read", "file_read", "Bash", "shell_exec", "Write", "Edit"] {
            assert_eq!(resolve_display_tool_name(name), canonical_tool_name(name));
        }
    }

    #[test]
    fn canonical_names_feed_edit_detection_consistently() {
        // PascalCase aliases canonicalize to the same lowercase names as the
        // native forms, so edit detection and summaries stay consistent.
        assert_eq!(canonical_tool_name("Read"), "read");
        assert_eq!(canonical_tool_name("Write"), "write");
        assert_eq!(canonical_tool_name("Edit"), "edit");
        assert_eq!(canonical_tool_name("Grep"), "grep");
        assert_eq!(canonical_tool_name("Agent"), "subagent");
        assert_eq!(canonical_tool_name("Skill"), "skill_manage");
        assert!(is_edit_tool_name("Write"));
        assert!(is_edit_tool_name("Edit"));
        assert!(is_edit_tool_name("Patch"));
        assert!(!is_edit_tool_name("Read"));
    }

    #[test]
    fn summarizes_tool_errors() {
        assert_eq!(
            concise_tool_error_summary("Error: missing field `command`").as_deref(),
            Some("invalid input: missing command")
        );
        assert_eq!(
            concise_tool_error_summary("--- Command finished with exit code: 2 ---").as_deref(),
            Some("exit 2")
        );
    }

    #[test]
    fn browser_error_summary_keeps_the_underlying_exception() {
        let summary = concise_tool_error_summary(
            "[browser] Error: Browser bridge action 'evaluate' failed: Error: Evaluate error: TypeError: /api is not a valid URL."
        ).unwrap();
        assert_eq!(summary, "evaluate: TypeError: /api is not a valid URL.");
    }

    #[test]
    fn browser_error_summary_keeps_the_suggestion_through_transport_wrappers() {
        let summary = concise_tool_error_summary(concat!(
            "Error: [tool timing: 4ms] [browser] Error: Unsupported browser action: ",
            "'get_page_content'. Did you mean 'get_content', 'open'? Valid actions: ...",
        ));
        assert_eq!(
            summary.as_deref(),
            Some("unsupported action 'get_page_content' · use 'get_content'")
        );
    }

    #[test]
    fn session_search_report_does_not_inherit_quoted_failure_status() {
        let report = concat!(
            "[tool timing: 12ms] ## Found 1 results for 'browser'\n\n",
            "### Result 1 - Browser interaction\n\n",
            "```\nError: [browser] Error: Bridge disconnected\nExit code: 1\n```",
        );
        assert!(!tool_output_looks_failed(report));
        assert_eq!(concise_tool_error_summary(report), None);
        assert!(tool_output_looks_failed(
            "Error: session index is unavailable"
        ));
    }

    #[test]
    fn truncation_keeps_emoji_and_wide_characters_whole() {
        assert_eq!(truncate_tail_display("👩‍💻中文", 4), "👩‍💻…");
        assert_eq!(truncate_head_display("中文👩‍💻", 4), "…👩‍💻");
    }

    #[test]
    fn unknown_tool_summaries_keep_the_fix_and_drop_the_registry_dump() {
        let summary = concise_tool_error_summary(
            "Error: Unknown tool: ls.intent. Did you mean: ls? Available tools: bash, ls, \
             read, swarm, todo, webfetch, websearch, write.",
        )
        .expect("unknown tool error should summarize");
        assert_eq!(summary, "unknown tool 'ls.intent' — did you mean 'ls'?");
        assert!(
            !summary.contains("Available tools"),
            "the registry dump must not reach the transcript row: {summary}"
        );
    }

    #[test]
    fn reads_through_a_leading_tool_label() {
        let summary = concise_tool_error_summary("[ls] Error: Unknown tool: ls.intent.")
            .expect("labelled error should summarize");
        assert_eq!(summary, "unknown tool 'ls.intent'");
    }

    #[test]
    fn repeat_refusals_summarize_to_their_count() {
        let summary = concise_tool_error_summary(
            "Error: Refusing to run `ls` again: this identical call already failed 2 times in \
             this session. Change the arguments or the approach — repeating it cannot succeed.",
        )
        .expect("refusal should summarize");
        assert_eq!(summary, "refused: 'ls' failed 2×");
    }

    #[test]
    fn generic_error_summaries_keep_their_head() {
        let summary = concise_tool_error_summary(&format!("Error: {}", "boom ".repeat(40)))
            .expect("generic error should summarize");
        assert!(summary.starts_with("error: boom boom"), "got: {summary}");
        assert!(summary.ends_with('…'), "got: {summary}");
    }

    #[test]
    fn detects_failed_tool_output() {
        assert!(tool_output_looks_failed("Status: failed"));
        assert!(tool_output_looks_failed("Exit code: 1"));
        assert!(tool_output_looks_failed(
            "✗ demo.txt: failed to find expected lines"
        ));
        assert!(tool_output_looks_failed(
            "[apply_patch] ✗ demo.txt: failed to find expected lines"
        ));
        assert!(!tool_output_looks_failed("Exit code: 0"));
        assert!(!tool_output_looks_failed("completed successfully"));
    }
}
