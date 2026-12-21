//! Request sizing and exact-duplicate tool-result reuse for turns with
//! many tool results. Never mutate session history, pairing IDs, or
//! the compaction cursor.
use super::{ContentBlock, Message};
use crate::alphacode_compaction_core::emergency_truncated_tool_result;

const MIN_EXCERPT: usize = 512;
type Replacement = ((usize, usize), String);

enum RequestPlan {
    Keep,
    Replace(Vec<Replacement>),
    Reduce(usize),
}

/// Reuse only exact, successful tool results in this request. A marker
/// must never point into another session or a compacted prefix.
pub(super) fn append_for_request(out: &mut Vec<Message>, active: &[Message], excess: usize) {
    match plan_request(active, excess) {
        RequestPlan::Keep => out.extend_from_slice(active),
        RequestPlan::Reduce(excess) => append_reduced(out, active, excess),
        RequestPlan::Replace(replacements) => {
            append_replaced(out, active, replacements);
        }
    }
}

/// Apply the same request budget plan while retaining ownership of unchanged
/// messages. The common no-rewrite path therefore transfers messages instead
/// of deep-cloning every content block.
pub(super) fn append_owned_for_request(
    out: &mut Vec<Message>,
    active: Vec<Message>,
    excess: usize,
) {
    match plan_request(&active, excess) {
        RequestPlan::Keep => out.extend(active),
        RequestPlan::Reduce(excess) => append_reduced_owned(out, active, excess),
        RequestPlan::Replace(replacements) => append_replaced_owned(out, active, replacements),
    }
}

fn plan_request(active: &[Message], excess: usize) -> RequestPlan {
    use std::collections::{HashMap, HashSet};

    const MIN_REPEAT: usize = 2048;
    // Tool name per pending tool-use id, so a duplicate marker can name
    // the tool that produced the retained first occurrence. Results
    // whose call is outside this request slice simply have no name.
    let mut tool_names = HashMap::new();
    let mut bodies = HashMap::new();
    let mut variants = HashMap::new();
    let mut protected = HashSet::new();
    let mut replacements = Vec::new();
    let mut savings = 0usize;
    let mut available = 0usize;
    for (message_index, message) in active.iter().enumerate() {
        for (block_index, block) in message.content.iter().enumerate() {
            if excess > 0
                && let ContentBlock::ToolResult {
                    content, is_error, ..
                } = block
                && *is_error != Some(true)
            {
                available = available.saturating_add(content.len().saturating_sub(MIN_EXCERPT));
            }
            match block {
                ContentBlock::ToolUse { id, name, .. } => {
                    if !id.is_empty() && id.len() <= 128 {
                        tool_names.insert(id.as_str(), name.as_str());
                    } else {
                        tool_names.remove(id.as_str());
                    }
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let tool_name = tool_names.remove(tool_use_id.as_str());
                    // Exact-duplicate reuse applies to every successful
                    // tool result, not just reads: identical bytes are
                    // already present earlier in this same request, so
                    // repeating them buys nothing. Failures are never
                    // deduplicated — an error body is the record of
                    // why a step must be retried, and two identical
                    // failures are two distinct events. A result with
                    // no usable id can neither anchor nor reference a
                    // marker, so it stays verbatim.
                    if *is_error == Some(true)
                        || content.len() < MIN_REPEAT
                        || tool_use_id.is_empty()
                        || tool_use_id.len() > 128
                    {
                        continue;
                    }
                    // Hash only a small sample. Compare the complete strings
                    // on a candidate hit. Same-size edits outside the sample
                    // get a full-text lookup only on collision.
                    let bytes = content.as_bytes();
                    let mid = bytes.len() / 2;
                    let sample = (
                        bytes.len(),
                        &bytes[..32],
                        &bytes[mid..mid + 32],
                        &bytes[bytes.len() - 32..],
                    );
                    let location = (message_index, block_index);
                    let current = (tool_use_id.as_str(), location, tool_name);
                    let (original, source) =
                        *bodies.entry(sample).or_insert((content.as_str(), current));
                    let (first, anchor, first_tool) = if original == content.as_str() {
                        source
                    } else {
                        *variants.entry(content.as_str()).or_insert(current)
                    };
                    if first == tool_use_id.as_str() {
                        continue;
                    }
                    if excess > 0 {
                        // Each reference replaces one result. Reserve the
                        // original exactly once, even for many duplicates.
                        let capacity = content.len() - MIN_EXCERPT;
                        if protected.insert(anchor) {
                            available = available.saturating_sub(capacity);
                        }
                        protected.insert(location);
                        available = available.saturating_sub(capacity);
                    }
                    // Name the earlier tool accurately: only a read is
                    // called a read. The full text stays in the stored
                    // session history; this marker is request-only.
                    let marker = match first_tool {
                        Some("read") => format!(
                            "[Read succeeded. Identical to earlier read {:?} in this request ({} bytes). Full text retained in session history.]",
                            first,
                            content.len()
                        ),
                        Some(name) => format!(
                            "[Tool result succeeded. Identical to earlier {} result {:?} in this request ({} bytes). Full text retained in session history.]",
                            name,
                            first,
                            content.len()
                        ),
                        None => format!(
                            "[Tool result succeeded. Identical to earlier tool result {:?} in this request ({} bytes). Full text retained in session history.]",
                            first,
                            content.len()
                        ),
                    };
                    savings = savings.saturating_add(content.len() - marker.len());
                    replacements.push(((message_index, block_index), marker));
                }
                _ => {}
            }
        }
    }

    // Keep exact reuse when a small additional excerpt can fit the request.
    // Protect both ends of every reference. If the remaining successes
    // cannot cover the deficit, fall back before shortening any failures.
    if excess > savings {
        let mut remaining = excess - savings;
        if remaining <= available && !replacements.is_empty() {
            'messages: for (mi, message) in active.iter().enumerate() {
                for (bi, block) in message.content.iter().enumerate() {
                    let ContentBlock::ToolResult {
                        content, is_error, ..
                    } = block
                    else {
                        continue;
                    };
                    if *is_error == Some(true)
                        || content.len() <= MIN_EXCERPT
                        || protected.contains(&(mi, bi))
                    {
                        continue;
                    }
                    let limit = content.len().saturating_sub(remaining).max(MIN_EXCERPT);
                    let excerpt = emergency_truncated_tool_result(content, limit);
                    remaining = remaining.saturating_sub(content.len() - excerpt.len());
                    replacements.push(((mi, bi), excerpt));
                    if remaining == 0 {
                        break 'messages;
                    }
                }
            }
        }
        if remaining > 0 {
            return RequestPlan::Reduce(excess);
        }
        replacements.sort_unstable_by_key(|(position, _)| *position);
    }
    if replacements.is_empty() {
        RequestPlan::Keep
    } else {
        RequestPlan::Replace(replacements)
    }
}

fn append_replaced(out: &mut Vec<Message>, active: &[Message], replacements: Vec<Replacement>) {
    let mut pending = replacements.into_iter().peekable();
    for (message_index, message) in active.iter().enumerate() {
        if pending
            .peek()
            .is_none_or(|((index, _), _)| *index != message_index)
        {
            out.push(message.clone());
            continue;
        }
        let mut content = Vec::with_capacity(message.content.len());
        for (block_index, block) in message.content.iter().enumerate() {
            if let ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                ..
            } = block
                && let Some((_, marker)) =
                    pending.next_if(|(key, _)| *key == (message_index, block_index))
            {
                content.push(ContentBlock::ToolResult {
                    tool_use_id: tool_use_id.clone(),
                    is_error: *is_error,
                    content: marker,
                });
            } else {
                content.push(block.clone());
            }
        }
        out.push(Message {
            role: message.role.clone(),
            content,
            timestamp: message.timestamp,
            tool_duration_ms: message.tool_duration_ms,
        });
    }
}

fn append_replaced_owned(
    out: &mut Vec<Message>,
    active: Vec<Message>,
    replacements: Vec<Replacement>,
) {
    let mut pending = replacements.into_iter().peekable();
    for (message_index, message) in active.into_iter().enumerate() {
        if pending
            .peek()
            .is_none_or(|((index, _), _)| *index != message_index)
        {
            out.push(message);
            continue;
        }
        let mut content = Vec::with_capacity(message.content.len());
        for (block_index, block) in message.content.into_iter().enumerate() {
            if let Some((_, marker)) =
                pending.next_if(|(key, _)| *key == (message_index, block_index))
            {
                match block {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        is_error,
                        ..
                    } => content.push(ContentBlock::ToolResult {
                        tool_use_id,
                        is_error,
                        content: marker,
                    }),
                    other => content.push(other),
                }
            } else {
                content.push(block);
            }
        }
        out.push(Message {
            role: message.role,
            content,
            timestamp: message.timestamp,
            tool_duration_ms: message.tool_duration_ms,
        });
    }
}

/// Allocate reductions oldest first within each class. A failure can be
/// the only record of why a step needs to be retried, so shrink it last.
fn append_reduced(out: &mut Vec<Message>, active: &[Message], excess: usize) {
    let success_capacity = active
        .iter()
        .flat_map(|msg| &msg.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                content, is_error, ..
            } if *is_error != Some(true) => Some(content.len().saturating_sub(MIN_EXCERPT)),
            _ => None,
        })
        .fold(0usize, usize::saturating_add);
    let mut successes = excess.min(success_capacity);
    let mut failures = excess - successes;
    for msg in active {
        if successes == 0 && failures == 0 {
            out.push(msg.clone());
            continue;
        }
        let mut blocks = Vec::with_capacity(msg.content.len());
        for block in &msg.content {
            if let ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } = block
            {
                let remaining = if *is_error == Some(true) {
                    &mut failures
                } else {
                    &mut successes
                };
                let reduction = (*remaining).min(content.len().saturating_sub(MIN_EXCERPT));
                if reduction > 0 {
                    let excerpt =
                        emergency_truncated_tool_result(content, content.len() - reduction);
                    *remaining = remaining.saturating_sub(content.len() - excerpt.len());
                    blocks.push(ContentBlock::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        content: excerpt,
                        is_error: *is_error,
                    });
                    continue;
                }
            }
            blocks.push(block.clone());
        }
        out.push(Message {
            role: msg.role.clone(),
            content: blocks,
            timestamp: msg.timestamp,
            tool_duration_ms: msg.tool_duration_ms,
        });
    }
}

fn append_reduced_owned(out: &mut Vec<Message>, active: Vec<Message>, excess: usize) {
    let success_capacity = active
        .iter()
        .flat_map(|msg| &msg.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                content, is_error, ..
            } if *is_error != Some(true) => Some(content.len().saturating_sub(MIN_EXCERPT)),
            _ => None,
        })
        .fold(0usize, usize::saturating_add);
    let mut successes = excess.min(success_capacity);
    let mut failures = excess - successes;
    for msg in active {
        if successes == 0 && failures == 0 {
            out.push(msg);
            continue;
        }
        let mut blocks = Vec::with_capacity(msg.content.len());
        for block in msg.content {
            match block {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let remaining = if is_error == Some(true) {
                        &mut failures
                    } else {
                        &mut successes
                    };
                    let reduction = (*remaining).min(content.len().saturating_sub(MIN_EXCERPT));
                    if reduction > 0 {
                        let excerpt =
                            emergency_truncated_tool_result(&content, content.len() - reduction);
                        *remaining = remaining.saturating_sub(content.len() - excerpt.len());
                        blocks.push(ContentBlock::ToolResult {
                            tool_use_id,
                            content: excerpt,
                            is_error,
                        });
                    } else {
                        blocks.push(ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        });
                    }
                }
                other => blocks.push(other),
            }
        }
        out.push(Message {
            role: msg.role,
            content: blocks,
            timestamp: msg.timestamp,
            tool_duration_ms: msg.tool_duration_ms,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(msg: &Message) -> (&str, &str, Option<bool>) {
        let ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } = &msg.content[0]
        else {
            panic!("lost tool result");
        };
        (tool_use_id, content, *is_error)
    }

    fn call(id: &str, name: &str) -> Message {
        Message {
            role: super::super::Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: id.into(),
                name: name.into(),
                input: serde_json::json!({"file_path": "notes.txt"}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn duplicate_results_reference_only_a_complete_active_body() {
        let body = "long source\n".repeat(400);
        let history = [
            call("a", "read"),
            Message::tool_result("a", &body, false),
            call("b", "read"),
            Message::tool_result("b", &body, false),
            call("c", "read"),
            Message::tool_result("c", &body, true),
            call("d", "write"),
            Message::tool_result("d", &body, false),
        ];
        let mut out = Vec::new();
        append_for_request(&mut out, &history, 1000);
        assert_eq!(out.len(), history.len());
        assert_eq!(result(&out[1]).1, body);
        assert_eq!(result(&out[3]).0, "b");
        assert!(result(&out[3]).1.contains("earlier read \"a\""));
        // Identical failure stays verbatim: errors are never deduplicated.
        assert_eq!(result(&out[5]), result(&history[5]));
        // A non-read duplicate is now reused too (previously only reads
        // were), and its marker names the earlier read accurately.
        assert!(result(&out[7]).1.contains("earlier read \"a\""));
        assert!(result(&out[7]).1.contains("retained in session history"));
        assert_eq!(result(&history[3]).1, body);
        assert_eq!(result(&history[7]).1, body);

        out.clear();
        append_for_request(&mut out, &history[2..], 0);
        assert_eq!(result(&out[1]).1, body);
        out.clear();
        append_for_request(&mut out, &history, usize::MAX);
        assert!(!result(&out[3]).1.contains("earlier read"));
    }

    /// Exact-duplicate reuse is not read-specific: a repeated shell or
    /// fetch body is replaced by a marker naming the earlier tool and
    /// id, the first occurrence stays complete, and an identical
    /// failure between them is never deduplicated.
    #[test]
    fn duplicate_non_read_results_are_reused_and_errors_are_not() {
        let body = "scan output line\n".repeat(300);
        let history = [
            call("s1", "bash"),
            Message::tool_result("s1", &body, false),
            call("s2", "bash"),
            Message::tool_result("s2", &body, true),
            call("f1", "webfetch"),
            Message::tool_result("f1", &body, false),
            call("s3", "bash"),
            Message::tool_result("s3", &body, false),
        ];
        let mut out = Vec::new();
        append_for_request(&mut out, &history, 0);
        assert_eq!(result(&out[1]).1, body, "first occurrence retained full");
        assert_eq!(result(&out[3]), result(&history[3]), "error not deduped");
        for index in [5, 7] {
            let marker = result(&out[index]).1;
            assert!(
                marker.contains("earlier bash result \"s1\""),
                "marker must name the earlier tool and id: {marker}"
            );
            assert!(marker.contains(&format!("{} bytes", body.len())));
            assert!(marker.contains("retained in session history"));
            assert!(!marker.contains("earlier read"));
        }
        // Stored history is untouched by the request projection.
        assert_eq!(result(&history[5]).1, body);
        assert_eq!(result(&history[7]).1, body);
    }

    /// Short successful results stay verbatim even when identical:
    /// below the repeat floor a marker saves nothing worth the
    /// indirection.
    #[test]
    fn short_duplicate_results_remain_visible() {
        let body = "ok\n".repeat(100);
        let history = [
            call("a", "bash"),
            Message::tool_result("a", &body, false),
            call("b", "bash"),
            Message::tool_result("b", &body, false),
        ];
        let mut out = Vec::new();
        append_for_request(&mut out, &history, 0);
        assert_eq!(result(&out[3]).1, body);
    }

    #[test]
    fn reuse_survives_extra_pressure_without_shortening_the_reference() {
        let body = "a".repeat(4096);
        let history = [
            call("a", "read"),
            Message::tool_result("a", &body, false),
            Message::tool_result("error", &body, true),
            Message::tool_result("log", &body, false),
            call("b", "read"),
            Message::tool_result("b", &body, false),
        ];
        let mut out = Vec::new();
        append_for_request(&mut out, &history, 5000);
        assert_eq!(result(&out[1]), result(&history[1]));
        assert_eq!(result(&out[2]), result(&history[2]));
        assert!(result(&out[5]).1.contains("earlier read"));
        let projected = result(&out[3]).1.len() + result(&out[5]).1.len();
        assert!(projected <= 2 * body.len() - 5000);
        assert_eq!(result(&history[3]).1, body);
    }

    #[test]
    fn repeated_same_size_edit_references_the_correct_revision() {
        let original = "a".repeat(4096);
        let mut edited = original.clone();
        edited.replace_range(150..151, "z");
        let history = [
            call("original", "read"),
            Message::tool_result("original", &original, false),
            call("edited", "read"),
            Message::tool_result("edited", &edited, false),
            call("again", "read"),
            Message::tool_result("again", &edited, false),
        ];
        let mut out = Vec::new();
        append_for_request(&mut out, &history, 0);
        assert_eq!(result(&out[1]).1, original);
        assert_eq!(result(&out[3]).1, edited);
        assert!(result(&out[5]).1.contains(r#"earlier read "edited""#));
    }

    #[test]
    fn same_size_edits_and_short_results_remain_visible() {
        for len in [3, 3000] {
            let body = "x".repeat(len);
            let mut other = body.clone();
            if len > 3 {
                // Same size and identical samples, different actual body.
                other.replace_range(100..101, "y");
            }
            let active = [
                call("a", "read"),
                Message::tool_result("a", &body, false),
                call("b", "read"),
                Message::tool_result("b", &other, false),
            ];
            let mut out = Vec::new();
            append_for_request(&mut out, &active, 0);
            assert_eq!(result(&out[3]).1, other);
        }
    }

    #[test]
    fn request_projection_releases_full_results_when_budget_grows() {
        let mut manager = crate::compaction::CompactionManager::new();
        manager.set_budget(4096);
        let text = "data".repeat(6000);
        let history = [
            Message::user("Review output"),
            Message::tool_result("r", &text, false),
        ];
        manager.seed_restored_messages_with(&history);
        let small = manager.messages_for_api_with(&history);
        assert!(result(&small[1]).1.len() < text.len());
        assert_eq!(result(&history[1]).1, text);
        manager.set_budget(128_000);
        let large = manager.messages_for_api_with(&history);
        assert_eq!(result(&large[1]), result(&history[1]));
    }

    #[test]
    fn preserve_errors_newer_results_and_original_transcript() {
        let text = format!("start{}end", "\u{754c}".repeat(2000));
        let active = [
            Message::tool_result("failure", &text, true),
            Message::tool_result("old", &text, false),
            Message::tool_result("recent", &text, false),
        ];
        let mut out = vec![Message::user("summary")];
        append_reduced(&mut out, &active, 3000);
        assert_eq!(out.len(), 4);
        assert_eq!(result(&out[1]), result(&active[0]));
        assert_eq!(result(&out[3]), result(&active[2]));
        let (id, body, error) = result(&out[2]);
        assert_eq!(id, "old");
        assert_ne!(error, Some(true));
        assert!(body.len() <= text.len() - 3000);
        assert!(body.starts_with("start") && body.ends_with("end"));
        assert_eq!(result(&active[1]).1, text);
    }

    #[test]
    fn impossible_budget_keeps_user_input_and_failure_tail() {
        let text = format!("{}final failure", "x".repeat(4000));
        let active = [
            Message::user("keep me"),
            Message::tool_result("r", &text, true),
        ];
        let mut out = Vec::new();
        append_reduced(&mut out, &active, usize::MAX);
        assert!(matches!(&out[0].content[0], ContentBlock::Text { text, .. } if text == "keep me"));
        let (id, body, error) = result(&out[1]);
        assert_eq!((id, error), ("r", Some(true)));
        assert_eq!(body.len(), MIN_EXCERPT);
        assert!(body.ends_with("final failure"));
    }
}
