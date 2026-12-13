use super::tool_output_looks_failed;

/// Parse batch result content to determine per-sub-call success/error.
/// Returns a Vec<bool> where `true` means that sub-call errored.
/// The batch output format is:
///   --- [1] tool_name ---
///   <output or Error: ...>
///   --- [2] tool_name ---
///   ...
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BatchSubResult {
    pub errored: bool,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BatchCompletionCounts {
    pub succeeded: usize,
    pub failed: usize,
}

impl BatchCompletionCounts {
    pub(crate) fn total(self) -> usize {
        self.succeeded.saturating_add(self.failed)
    }
}

pub(crate) fn batch_section_index(line: &str) -> Option<usize> {
    let line = strip_timing(line);
    let rest = line.strip_prefix("--- [")?.strip_suffix(" ---")?;
    let (index, name) = rest.split_once("] ")?;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    index.parse::<usize>().ok().filter(|&i| i > 0)
}

fn strip_timing(line: &str) -> &str {
    line.strip_prefix("[tool timing: ")
        .and_then(|tail| tail.split_once(']'))
        .map_or(line, |(_, rest)| rest.trim_start())
}

/// The cancellation report records outcomes without ordinary output sections.
/// Never infer success for a missing row or a partially received report.
pub(crate) fn interrupted_batch_outcomes(content: &str, total: usize) -> Option<Vec<&str>> {
    let mut lines = content.lines();
    let first = strip_timing(lines.next()?.trim());
    let first = first.strip_prefix("Error: ").unwrap_or(first);
    if first.starts_with("Batch interrupted before dispatch. No calls started.") {
        return Some(vec!["skipped"; total.min(20)]);
    }
    if !first.starts_with("Batch interrupted.") {
        return None;
    }
    let mut outcomes = Vec::new();
    for line in lines.take(total.min(20)) {
        let Some((number, row)) = line.strip_prefix('[').and_then(|s| s.split_once("] ")) else {
            break;
        };
        if number.parse::<usize>().ok() != Some(outcomes.len() + 1) {
            break;
        }
        let Some((_, status)) = row.split_once(' ') else {
            break;
        };
        outcomes.push(status);
    }
    Some(outcomes)
}

pub(crate) fn is_batch_footer_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Completed: ") else {
        return false;
    };
    let Some((successes, rest)) = rest.split_once(" succeeded, ") else {
        return false;
    };
    let Some(failures) = rest.strip_suffix(" failed") else {
        return false;
    };

    !successes.is_empty()
        && !failures.is_empty()
        && successes.chars().all(|ch| ch.is_ascii_digit())
        && failures.chars().all(|ch| ch.is_ascii_digit())
}

pub(crate) fn parse_batch_completion_counts(content: &str) -> Option<BatchCompletionCounts> {
    for line in content.lines().rev() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Completed: ") else {
            continue;
        };
        let Some((successes, rest)) = rest.split_once(" succeeded, ") else {
            continue;
        };
        let Some(failures) = rest.strip_suffix(" failed") else {
            continue;
        };
        let Ok(succeeded) = successes.parse::<usize>() else {
            continue;
        };
        let Ok(failed) = failures.parse::<usize>() else {
            continue;
        };
        return Some(BatchCompletionCounts { succeeded, failed });
    }
    None
}

pub(crate) fn finalize_batch_section(raw: &str) -> BatchSubResult {
    let mut content = raw.trim_end_matches(['\n', '\r']).to_string();
    if let Some((body, footer)) = content.rsplit_once("\n\n") {
        if is_batch_footer_line(footer.trim()) {
            content = body.trim_end_matches(['\n', '\r']).to_string();
        }
    } else if is_batch_footer_line(content.trim()) {
        content.clear();
    }

    let errored = tool_output_looks_failed(&content);

    BatchSubResult { errored, content }
}

#[cfg(test)]
pub(crate) fn parse_batch_sub_outputs(content: &str) -> Vec<BatchSubResult> {
    parse_batch_sub_outputs_by_index(content)
        .into_values()
        .collect()
}

pub(crate) fn parse_batch_sub_outputs_by_index(
    content: &str,
) -> std::collections::BTreeMap<usize, BatchSubResult> {
    let mut results = std::collections::BTreeMap::new();
    let mut current_index: Option<usize> = None;
    let mut current_content_start: Option<usize> = None;
    let mut current_pos = 0usize;

    while current_pos < content.len() {
        let line_start = current_pos;
        let rest = &content[current_pos..];
        let (line, next_pos) = if let Some(rel_end) = rest.find('\n') {
            let end = current_pos + rel_end + 1;
            (&content[current_pos..end], end)
        } else {
            (&content[current_pos..], content.len())
        };
        current_pos = next_pos;
        let trimmed = line.trim_end_matches(['\n', '\r']);

        if let Some(index) = batch_section_index(trimmed)
            && current_index.is_none_or(|previous| index > previous)
        {
            if let (Some(prev_index), Some(start)) = (current_index, current_content_start) {
                results.insert(
                    prev_index,
                    finalize_batch_section(&content[start..line_start]),
                );
            }
            current_index = Some(index);
            current_content_start = Some(current_pos);
        }
    }

    if let (Some(index), Some(start)) = (current_index, current_content_start) {
        results.insert(index, finalize_batch_section(&content[start..]));
    }

    if let Some(counts) = parse_batch_completion_counts(content)
        && counts.total() == results.len()
    {
        // Successful reads may contain literal examples beginning with
        // "Error:". Prefer the batch footer when all outcomes agree.
        if counts.failed == 0 || counts.succeeded == 0 {
            for result in results.values_mut() {
                result.errored = counts.failed > 0;
            }
        }
    }
    results
}

/// Normalize a batch sub-call object to the effective parameters payload.
/// Supports both canonical shape ({"tool": "...", "parameters": {...}})
/// and recovered flat shape ({"tool": "...", "file_path": "...", ...}).
pub(crate) fn batch_subcall_params(call: &serde_json::Value) -> serde_json::Value {
    if let Some(params) = call.get("parameters") {
        return params.clone();
    }

    if let Some(obj) = call.as_object() {
        let mut flat = serde_json::Map::new();
        for (k, v) in obj {
            if k != "tool" && k != "name" && k != "intent" {
                flat.insert(k.clone(), v.clone());
            }
        }
        return serde_json::Value::Object(flat);
    }

    serde_json::Value::Object(serde_json::Map::new())
}

/// Recover a batch sub-call's model-provided intent from either supported
/// shape: beside `tool`, or inside the canonical `parameters` payload.
pub(crate) fn batch_subcall_intent(
    call: &serde_json::Value,
    params: &serde_json::Value,
) -> Option<String> {
    call.get("intent")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|intent| !intent.is_empty())
        .map(ToString::to_string)
        .or_else(|| crate::message::ToolCall::intent_from_input(params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_first_batch_section_with_tool_timing_prefix() {
        let content = "[tool timing: start=2026-05-14T14:10:08.525Z finish=2026-05-14T14:10:08.598Z duration=73ms] --- [1] bash ---\nfirst output\n\n--- [2] bash ---\nsecond output\n\nCompleted: 2 succeeded, 0 failed";

        let parsed = parse_batch_sub_outputs_by_index(content);

        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed.get(&1).map(|result| result.content.as_str()),
            Some("first output")
        );
        assert_eq!(
            parsed.get(&2).map(|result| result.content.as_str()),
            Some("second output")
        );
    }

    #[test]
    fn literal_error_examples_and_header_fragments_stay_in_successful_output() {
        let content = "--- [1] read ---\nError: example\nlog --- [2] bash ---\n--- [1] read ---\n\nCompleted: 1 succeeded, 0 failed";
        let results = parse_batch_sub_outputs(content);
        assert_eq!(results.len(), 1);
        assert!(!results[0].errored);
        assert!(results[0].content.contains("log --- [2] bash ---"));
        assert!(results[0].content.ends_with("--- [1] read ---"));
    }

    #[test]
    fn pre_dispatch_stop_skips_every_call_and_partial_reports_do_not_guess() {
        assert_eq!(
            interrupted_batch_outcomes(
                "Error: Batch interrupted before dispatch. No calls started.",
                2
            ),
            Some(vec!["skipped", "skipped"])
        );
        assert_eq!(
            interrupted_batch_outcomes(
                "Batch interrupted. 1 of 3 calls started.\n[1] read succeeded\n[3] write skipped",
                3
            ),
            Some(vec!["succeeded"])
        );
    }

    #[test]
    fn rejects_non_header_lines_containing_batch_marker() {
        assert_eq!(
            batch_section_index("output mentions --- [1] bash --- inline"),
            None
        );
    }
}
