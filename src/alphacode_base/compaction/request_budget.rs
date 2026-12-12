//! Last-resort request sizing for turns with many tool results.
//! Never mutate session history, pairing IDs, or the compaction cursor.
use super::{ContentBlock, Message};
use crate::alphacode_compaction_core::emergency_truncated_tool_result;

const MIN_EXCERPT: usize = 512;

/// Allocate reductions oldest first within each class. A failure can be
/// the only record of why a step needs to be retried, so shrink it last.
pub(super) fn append_reduced(out: &mut Vec<Message>, active: &[Message], excess: usize) {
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
