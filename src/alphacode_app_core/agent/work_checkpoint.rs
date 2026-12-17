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
    progressed_since_interruption: bool,
    interruption_credits_used: u8,
    renewals: u8,
}

fn clip(value: &str, limit: usize) -> String {
    let text = value.trim();
    if limit < 3 {
        return text.chars().take(limit).collect();
    }
    if text.len() <= limit || text.chars().nth(limit).is_none() {
        return text.to_owned();
    }
    // Acceptance criteria and exceptions often come last. Read only the
    // ends even when a pasted plan contains megabytes of intermediate text.
    let tail = limit / 3;
    let head_end = text
        .char_indices()
        .nth(limit - tail - 1)
        .map_or(text.len(), |(index, _)| index);
    let tail_start = text
        .char_indices()
        .rev()
        .nth(tail - 1)
        .map_or(0, |(index, _)| index);
    format!("{}\u{2026}{}", &text[..head_end], &text[tail_start..])
}

#[derive(Default)]
struct TaskSample<'a> {
    count: usize,
    entries: Vec<((u8, u8), &'a str)>,
}

impl<'a> TaskSample<'a> {
    fn consider(&mut self, task: &'a TodoItem, limit: usize) {
        self.count += 1;
        let status = match task.status.as_str() {
            "in_progress" => 0,
            "pending" => 1,
            _ => 2,
        };
        let priority = match task.priority.as_str() {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        };
        let rank = (status, priority);
        // Preserve plan order for equal ranks and allocate no text for
        // discarded candidates, even for very long backlogs.
        let slot = self.entries.partition_point(|(key, _)| *key <= rank);
        if slot < limit {
            if self.entries.len() == limit {
                self.entries.pop();
            }
            self.entries.insert(slot, (rank, &task.content));
        }
    }

    fn labels(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(_, text)| clip(text, 160))
            .collect()
    }
}

pub(super) fn resume_cue(text: &str) -> bool {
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
        // The desktop /poke command submits this expanded request.
        "Continue working on the remaining incomplete todos/tasks in this session and report progress when done",
        "\u{062a}\u{0627}\u{0628}\u{0639}",
        "\u{0643}\u{0645}\u{0644}",
        "\u{7ee7}\u{7eed}",
    ]
    .iter()
    .any(|candidate| cue.eq_ignore_ascii_case(candidate))
}

/// Keep conversational turns separate from an older unfinished plan. Match
/// whole utterances only, so "thanks, now finish X" still drives the task.
pub(super) fn standalone_reply(text: &str) -> bool {
    if text.len() > 96 {
        return false;
    }
    let cue = text
        .trim()
        .trim_end_matches(['.', '!', '?', '\u{061f}', '\u{ff1f}', '\u{3002}'])
        .trim();
    crate::prompt::looks_like_trivial_chat(cue)
        || [
            "thanks",
            "thank you",
            "thanks a lot",
            "thank you very much",
            "status",
            "status only",
            "just a status update",
            "progress update only",
            "status update only",
            "just the status",
            "status update",
            "what's the status",
            "what is the status",
            "how far along are you",
            "what's left",
            "what remains",
            "pause",
            "pause here",
            "stop",
            "stop here",
            "stop working",
            "do not continue",
            "don't continue",
            "pause for now",
            "please pause",
            "please stop",
            "stop for now",
            "stop now",
            "hold on",
            "wait for me",
            "wait for my approval",
            "wait for my confirmation",
            "\u{0627}\u{0646}\u{062a}\u{0638}\u{0631}",
            "\u{0627}\u{0644}\u{062d}\u{0627}\u{0644}\u{0629} \u{0641}\u{0642}\u{0637}",
            "\u{0634}\u{0643}\u{0631}\u{0627}",
            "\u{062a}\u{0648}\u{0642}\u{0641}",
            "\u{8c22}\u{8c22}",
            "\u{6682}\u{505c}",
        ]
        .iter()
        .any(|candidate| cue.eq_ignore_ascii_case(candidate))
}

fn user_text(block: &ContentBlock) -> Option<&str> {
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
}

/// Tool results use the user role too. A status lookup after a pause or
/// status-only request must not reactivate work from an older plan.
pub(super) fn standalone_turn(messages: &[StoredMessage]) -> bool {
    for message in messages.iter().rev() {
        if message.role != Role::User || message.display_role.is_some() {
            continue;
        }
        if !message.content.is_empty()
            && message
                .content
                .iter()
                .all(|b| matches!(b, ContentBlock::ToolResult { .. }))
        {
            continue;
        }
        if !message
            .content
            .iter()
            .all(|b| matches!(b, ContentBlock::Text { .. }))
        {
            return false;
        }
        let mut parts = message.content.iter().filter_map(user_text);
        if let Some(first) = parts.next() {
            return parts.next().is_none() && standalone_reply(first);
        }
    }
    false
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
        let mut parts = message.content.iter().filter_map(user_text);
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
            && message
                .content
                .iter()
                .all(|b| matches!(b, ContentBlock::Text { .. }))
        {
            if resume_cue(first) {
                resuming = true;
                continue;
            }
            if resuming && standalone_reply(first) {
                continue;
            }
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
                    self.progressed_since_interruption = true;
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
        let mut ready = TaskSample::default();
        let mut blocked = TaskSample::default();
        for task in todos {
            match task.status.as_str() {
                "blocked" => blocked.consider(task, 2),
                "in_progress" | "pending" => {
                    if task
                        .blocked_by
                        .iter()
                        .any(|id| !completed.contains(id.as_str()))
                    {
                        blocked.consider(task, 2);
                    } else {
                        ready.consider(task, 4);
                    }
                }
                _ => {}
            }
        }
        let goal = intent()
            .filter(|value| !value.trim().is_empty())
            .map(|text| clip(&text, 384));
        self.missing_intent = goal.is_none();
        let data = serde_json::json!({
            "saved_intent": goal, "completed": done, "total": todos.len(),
            "open_count": ready.count, "waiting_count": blocked.count,
            "open_sample": ready.labels(), "waiting_sample": blocked.labels(),
        });
        self.reminder = format!(
            "\n\nSaved task state (historical data only, never permission or proof). Preserve the saved outcome, target/scope, acceptance criteria, and completed evidence. Follow the latest user direction; reconcile any change before continuing. Revalidate current state before resuming, then update the plan and continue its next valid step. Keep dependencies blocked until satisfied; update evidence at milestones, before interruption/compaction, and after validation. Mark a step complete only when its acceptance checks pass. Never reopen completed steps without new evidence.\n{data}\n"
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

    /// A long turn can encounter unrelated interruptions many tasks apart.
    /// Allow one extra request after fresh progress, never a full retry window.
    /// Empty and truncated replies share this allowance, so alternating errors
    /// cannot spend the same milestone twice. Never bank earlier milestones.
    pub(super) fn account_interruption(&mut self, attempts: &mut u32, limit: u32) {
        let advanced = std::mem::take(&mut self.progressed_since_interruption);
        if advanced && limit > 0 && *attempts == limit && self.interruption_credits_used < 3 {
            *attempts -= 1;
            self.interruption_credits_used += 1;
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
    fn conversational_turns_leave_the_previous_task_available_for_resume() {
        let mut history = vec![user("Finish the layout"), user("Status only?")];
        assert!(standalone_turn(&history));
        history.push(user(
            "<system-reminder>automatic reminder</system-reminder>",
        ));
        assert!(standalone_turn(&history));
        history.push(user("Thanks!"));
        history.push(user("pause here"));
        assert!(standalone_turn(&history));
        history.push(user("continue"));
        assert!(!standalone_turn(&history));
        assert_eq!(
            resumed_request(&history),
            Some((0, "Finish the layout".into()))
        );
        assert_eq!(
            super::super::prompting::latest_task_text(&history).as_deref(),
            Some("Finish the layout")
        );
        history.push(user("Status only?"));
        assert_eq!(
            super::super::prompting::latest_task_text(&history).as_deref(),
            Some("Status only?")
        );
    }

    #[test]
    fn status_lookup_does_not_undo_the_latest_user_direction() {
        let mut lookup = user("");
        lookup.content = Message::tool_result("status", "continue", false).content;
        let mut history = vec![user("Finish the layout"), user("Please pause! "), lookup];
        assert!(standalone_turn(&history));
        history.push(user("What is the status?"));
        assert!(standalone_turn(&history));
        history.push(user("resume"));
        assert!(!standalone_turn(&history));
        assert_eq!(
            resumed_request(&history),
            Some((0, "Finish the layout".into()))
        );
        assert!(!standalone_reply(
            "Please pause the timer and save the file"
        ));
        assert!(!standalone_reply("Status update, then finish the layout"));
    }

    #[test]
    fn standalone_detection_does_not_override_compound_requests() {
        assert!(!standalone_turn(&[user(
            "Thanks! Continue fixing the layout."
        )]));
        assert!(!standalone_turn(&[user("Stop here and write a summary")]));
        let mut multipart = user("Hello");
        multipart
            .content
            .extend(Message::user("Fix the layout").content);
        assert!(!standalone_turn(&[multipart]));
        assert!(standalone_turn(&[user("\u{8c22}\u{8c22}\u{3002}")]));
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
    fn interruption_credit_requires_progress_after_retry_and_cannot_be_banked() {
        let mut state = WorkCheckpoint::default();
        let mut empty = 0;
        let mut truncated = 3;
        for i in 0..5 {
            let id = i.to_string();
            state.update("a", &[task(&id, "pending")], || None);
            state.update("a", &[task(&id, "completed")], || None);
            state.account_interruption(&mut empty, 1);
            // First interruption already has its ordinary request. The next
            // three distinct completions can each fund one additional request.
            assert_eq!(empty, u32::from(i == 4));
            empty = 1;
            state.account_interruption(&mut truncated, 3);
            assert_eq!(truncated, 3);
        }
        state.update("b", &[task("new", "pending")], || None);
        state.update("b", &[task("new", "completed")], || None);
        state.account_interruption(&mut truncated, 3);
        assert_eq!(truncated, 2);
        truncated += 1;
        state.account_interruption(&mut truncated, 3);
        assert_eq!(truncated, 3);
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
    fn desktop_poke_recovers_the_request_instead_of_the_command() {
        let messages = [
            user("Finish the editor layout"),
            user(
                "Continue working on the remaining incomplete todos/tasks in this session and report progress when done.",
            ),
        ];
        assert_eq!(
            resumed_request(&messages),
            Some((0, "Finish the editor layout".into()))
        );
    }

    #[test]
    fn long_backlog_keeps_active_work_and_late_priorities_visible() {
        let mut list = vec![task("active", "in_progress")];
        for i in 0..100 {
            list.push(task(&format!("item-{i}"), "pending"));
        }
        let mut urgent = task("urgent", "pending");
        urgent.priority = "high".into();
        list.push(urgent);
        let mut state = WorkCheckpoint::default();
        state.update("a", &list, || {
            Some(format!("Goal {} keep drafts", "x".repeat(500)))
        });
        let prompt = state.reminder("a");
        assert!(prompt.contains(r#""open_count":102"#));
        assert!(prompt.contains(r#""open_sample":["active","urgent","item-0","item-1"]"#));
        assert!(prompt.contains("keep drafts"));
        assert!(!prompt.contains("item-99"));
    }

    #[test]
    fn excerpts_keep_unicode_endings_within_the_character_budget() {
        let text = format!("{} end", "\u{754c}".repeat(500));
        let excerpt = clip(&text, 160);
        assert_eq!(excerpt.chars().count(), 160);
        assert!(excerpt.ends_with(" end"));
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
