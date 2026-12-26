use super::*;

impl Agent {
    pub(crate) fn add_message(&mut self, role: Role, content: Vec<ContentBlock>) -> String {
        let is_user = role == Role::User;
        let id = self.session.add_message(role, content);
        self.update_output_language_pin(is_user);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.messages.last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    pub(crate) fn add_message_with_display_role(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        display_role: Option<StoredDisplayRole>,
    ) -> String {
        let is_user = role == Role::User;
        let id = self
            .session
            .add_message_with_display_role(role, content, display_role);
        self.update_output_language_pin(is_user);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.messages.last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    pub(crate) fn add_message_with_duration(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        duration_ms: Option<u64>,
    ) -> String {
        let is_user = role == Role::User;
        let id = self
            .session
            .add_message_with_duration(role, content, duration_ms);
        self.update_output_language_pin(is_user);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.messages.last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    pub(crate) fn add_message_ext(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        duration_ms: Option<u64>,
        token_usage: Option<crate::session::StoredTokenUsage>,
    ) -> String {
        let is_user = role == Role::User;
        let id = self
            .session
            .add_message_ext(role, content, duration_ms, token_usage);
        self.update_output_language_pin(is_user);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.messages.last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    /// Pin the session language from a genuine operator turn.
    ///
    /// The pin is persisted on the session so it survives compaction folding
    /// the operator's turns into a summary; without it, post-compaction
    /// narration anchored on the summary's language and flipped mid-work
    /// (English sessions narrating in Chinese). Harness injections and
    /// display-only rows are not the operator speaking and never re-pin.
    fn update_output_language_pin(&mut self, is_user: bool) {
        if !is_user {
            return;
        }
        let Some(message) = self.session.messages.last() else {
            return;
        };
        if !crate::session::is_visible_conversation_message(message) {
            return;
        }
        let text: String = message
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(tag) = crate::output_language::infer_output_language(&text) {
            self.session.output_language = Some(tag);
        }
    }
}
