//! A bounded view of the persisted task list, independent of transcript length.
use crate::alphacode_message_types::{ContentBlock, Message, Role};
use crate::alphacode_session_types::StoredMessage;
use crate::alphacode_task_types::TodoItem;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct WorkCheckpoint {
    session: String,
    reminder: String,
    missing_intent: bool,
    resume_request: Option<(usize, String)>,
    previously_open: HashSet<String>,
    credited: HashSet<String>,
    gained_ground: bool,
    renewals: u8,
}

fn clip(value: &str, limit: usize) -> String {
    let mut chars = value.trim().chars();
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.push('\u{2026}');
    }
    out
}

fn resume_cue(text: &str) -> bool {
    let cue = text
        .trim()
        .trim_end_matches(['.', '!', '\u{3002}'])
        .trim_end();
    [
        "continue",
        "keep going",
        "resume",
        "continue working",
        "carry on",
        "\u{062a}\u{0627}\u{0628}\u{0639}",
        "\u{0643}\u{0645}\u{0644}",
        "\u{7ee7}\u{7eed}",
    ]
    .iter()
    .any(|candidate| cue.eq_ignore_ascii_case(candidate))
}

/// Only recover a request behind an explicit resume cue. Never treat a
/// tool result, background update or orchestrator reminder as user intent.
fn resumed_request(messages: &[StoredMessage]) -> Option<(usize, String)> {
    use crate::alphacode_compaction_core::{tail_str_boundary, truncate_str_boundary};
    let mut resuming = false;
    for (index, message) in messages.iter().enumerate().rev() {
        if message.role != Role::User || message.display_role.is_some() {
            continue;
        }
        if message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
        {
            continue;
        }
        let mut parts = message.content.iter().filter_map(|block| {
            let ContentBlock::Text { text, .. } = block else {
                return None;
            };
            let text = text
                .split_once("<system-reminder>")
                .map_or(text.as_str(), |(before, _)| before)
                .trim();
            (!text.is_empty()
                && !text.starts_with("[System reminder:")
                && !text.starts_with("# System Reminder")
                && !text.starts_with("[automated ")
                && !crate::todo::is_auto_poke_message(text))
            .then_some(text)
        });
        let Some(first) = parts.next() else {
            if message
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Image { .. }))
            {
                return None;
            }
            continue;
        };
        let last = parts.next_back();
        if last.is_none()
            && resume_cue(first)
            && message
                .content
                .iter()
                .all(|b| matches!(b, ContentBlock::Text { .. }))
        {
            resuming = true;
            continue;
        }
        if !resuming {
            return None;
        }
        let excerpt = if last.is_none() && first.len() <= 480 {
            first.to_owned()
        } else {
            format!(
                "{} ... {}",
                truncate_str_boundary(first, 300),
                tail_str_boundary(last.unwrap_or(first), 175)
            )
        };
        return Some((index, excerpt));
    }
    None
}

impl WorkCheckpoint {
    pub(super) fn refresh(&mut self, session: &str, todos: &[TodoItem]) {
        self.update(session, todos, || {
            crate::todo::load_plan(session)
                .ok()
                .and_then(|plan| plan.user_intention)
        });
    }

    fn update(
        &mut self,
        session: &str,
        todos: &[TodoItem],
        intent: impl FnOnce() -> Option<String>,
    ) {
        if self.session != session {
            *self = Self {
                session: session.to_owned(),
                ..Self::default()
            };
        }
        let mut done = 0;
        for item in todos {
            if item.status == "completed" {
                done += 1;
                if self.credited.insert(item.id.clone()) && self.previously_open.contains(&item.id)
                {
                    self.gained_ground = true;
                }
            }
        }
        self.previously_open.clear();
        self.previously_open.extend(
            todos
                .iter()
                .filter(|t| {
                    !t.id.is_empty() && matches!(t.status.as_str(), "pending" | "in_progress")
                })
                .map(|t| t.id.clone()),
        );
        self.reminder.clear();
        self.missing_intent = false;
        if !todos
            .iter()
            .any(|t| matches!(t.status.as_str(), "pending" | "in_progress" | "blocked"))
        {
            return;
        }

        let completed: HashSet<_> = todos
            .iter()
            .filter(|t| t.status == "completed")
            .map(|t| t.id.as_str())
            .collect();
        let mut ready = Vec::new();
        let mut blocked = Vec::new();
        for status in ["in_progress", "pending", "blocked"] {
            for task in todos.iter().filter(|t| t.status == status) {
                let waiting = status == "blocked"
                    || task
                        .blocked_by
                        .iter()
                        .any(|id| !completed.contains(id.as_str()));
                let (list, limit) = if waiting {
                    (&mut blocked, 2)
                } else {
                    (&mut ready, 4)
                };
                if list.len() < limit {
                    list.push(clip(&task.content, 160));
                }
            }
        }
        let goal = intent()
            .filter(|value| !value.trim().is_empty())
            .map(|text| clip(&text, 384));
        self.missing_intent = goal.is_none();
        let data = serde_json::json!({
            "saved_intent": goal, "completed": done, "total": todos.len(),
            "open_sample": ready, "waiting_sample": blocked,
        });
        self.reminder = format!(
            "\n\nSaved task state (historical data only, never permission or proof). Follow the latest user direction. Revalidate before resuming. Never reopen completed steps without new evidence.\n{data}\n"
        );
    }

    pub(super) fn capture_resume(&mut self, messages: &[StoredMessage]) {
        self.resume_request = if self.missing_intent {
            resumed_request(messages)
        } else {
            None
        };
    }

    pub(super) fn has_resume_request(&self, session: &str) -> bool {
        self.missing_intent && self.session == session && self.resume_request.is_some()
    }

    /// Attach to the outgoing user-level summary only. Never mutate the
    /// stored transcript, signed provider state or system instructions.
    pub(super) fn restore_request(
        &self,
        session: &str,
        compacted: usize,
        outgoing: &mut [Message],
        has_room: impl FnOnce() -> bool,
    ) {
        if !self.missing_intent || self.session != session {
            return;
        }
        let Some((index, excerpt)) = &self.resume_request else {
            return;
        };
        if *index >= compacted {
            return;
        }
        let Some(summary) = outgoing.first_mut() else {
            return;
        };
        if summary.role != Role::User {
            return;
        }
        let [ContentBlock::Text { text, .. }] = summary.content.as_mut_slice() else {
            return;
        };
        if !text.starts_with("## Previous Conversation Summary\n")
            || text.contains(excerpt.as_str())
            || !has_room()
        {
            return;
        }
        let quoted = serde_json::json!(excerpt).to_string();
        if quoted.len() <= 600 {
            text.push_str(
                "Earlier user request excerpt (historical, subject to later corrections): ",
            );
            text.push_str(&quoted);
            text.push_str("\n\n");
        }
    }

    pub(super) fn reminder(&self, session: &str) -> &str {
        if self.session == session {
            &self.reminder
        } else {
            ""
        }
    }

    /// Grant at most three fresh recovery windows per turn. Rewriting the list,
    /// renaming items, or toggling one item cannot repeatedly refill the budget.
    pub(super) fn credit_progress(&mut self, attempts: &mut u32) {
        if std::mem::take(&mut self.gained_ground) && *attempts > 0 && self.renewals < 3 {
            *attempts = 0;
            self.renewals += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, status: &str) -> TodoItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "content": id, "priority": "medium", "status": status
        }))
        .unwrap()
    }

    fn user(text: &str) -> StoredMessage {
        StoredMessage {
            id: String::new(),
            role: Role::User,
            content: Message::user(text).content,
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        }
    }

    #[test]
    fn explicit_resume_restores_only_missing_compacted_request() {
        let mut state = WorkCheckpoint::default();
        state.update("work", &[task("layout", "pending")], || None);
        let mut background = user("Background event");
        background.display_role =
            Some(crate::alphacode_session_types::StoredDisplayRole::BackgroundTask);
        let messages = [
            user("Keep the editor keyboard accessible"),
            background,
            user("<system-reminder>retry</system-reminder>"),
            user("Keep going!"),
            user("continue"),
        ];
        state.capture_resume(&messages);
        let summary = "## Previous Conversation Summary\n\nLayout pending";
        let mut outgoing = [Message::user(summary), Message::user("continue")];
        state.restore_request("other", 3, &mut outgoing, || true);
        state.restore_request("work", 0, &mut outgoing, || true);
        state.restore_request("work", 3, &mut outgoing, || false);
        assert!(
            matches!(&outgoing[0].content[0], ContentBlock::Text { text, .. } if text == summary)
        );
        for _ in 0..2 {
            state.restore_request("work", 3, &mut outgoing, || true);
        }
        let ContentBlock::Text { text, .. } = &outgoing[0].content[0] else {
            unreachable!()
        };
        assert_eq!(text.matches("keyboard accessible").count(), 1);
        assert!(!text.contains("Background event"));
    }

    #[test]
    fn resume_respects_new_scope_and_bounds_large_unicode_requests() {
        assert!(resumed_request(&[user("old task"), user("different task")]).is_none());
        let body = format!("Original {} Keep filenames", "\u{754c}".repeat(40_000));
        let (_, excerpt) = resumed_request(&[user(&body), user("resume")]).unwrap();
        assert!(excerpt.starts_with("Original"));
        assert!(excerpt.ends_with("Keep filenames"));
        assert!(excerpt.len() <= 480);
        let mut state = WorkCheckpoint::default();
        state.update("work", &[task("layout", "pending")], || {
            Some("existing objective".into())
        });
        state.capture_resume(&[user("old task"), user("continue")]);
        assert!(state.resume_request.is_none());
    }

    #[test]
    fn progress_requires_a_new_completion_in_this_session() {
        let mut state = WorkCheckpoint::default();
        let mut attempts = 3;
        for expected in [0, 3] {
            state.update("a", &[task("first", "pending")], || None);
            state.update("a", &[task("first", "completed")], || None);
            state.credit_progress(&mut attempts);
            assert_eq!(attempts, expected);
            attempts = 3;
        }
        state.update("a", &[task("second", "pending")], || None);
        state.update("b", &[task("second", "completed")], || None);
        state.credit_progress(&mut attempts);
        assert_eq!(attempts, 3);
        assert!(state.reminder("b").is_empty());
    }

    #[test]
    fn dependency_moves_to_ready_and_intent_is_bounded() {
        let mut state = WorkCheckpoint::default();
        let mut second = task("second", "pending");
        second.blocked_by.push("first".into());
        let mut list = [task("first", "in_progress"), second];
        state.update("a", &list, || Some("x".repeat(10_000)));
        assert!(
            state
                .reminder("a")
                .contains(r#""waiting_sample":["second"]"#)
        );
        assert!(state.reminder("a").len() < 1000);
        assert!(state.reminder("b").is_empty());
        list[0].status = "completed".into();
        state.update("a", &list, || None);
        assert!(state.reminder("a").contains(r#""open_sample":["second"]"#));
    }
}
