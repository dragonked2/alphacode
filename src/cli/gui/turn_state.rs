//! Lifecycle of a prompt submitted from an owned desktop chat.

use super::{OwnedChat, append_reply};

pub(super) const RESPONSE_READY: &str = "Response ready";

const EMPTY_RESPONSE_MESSAGE: &str =
    "AlphaCode returned no reply. Check the selected model or try sending the prompt again.";

impl OwnedChat {
    pub(super) fn finish_turn(&mut self, detail: &str, error: Option<String>) {
        self.busy = false;
        self.live_thinking.active = false;
        self.input_request = None;
        self.turn_started_at = None;
        self.api_call_started_at = None;
        self.detail = detail.to_owned();
        self.error = error;
        self.notify_live_change();
    }

    pub(super) fn finish_response(&mut self) {
        if self.reply.trim().is_empty() && self.generated_images.is_empty() {
            self.reply.clear();
            append_reply(&mut self.transcript, EMPTY_RESPONSE_MESSAGE);
            append_reply(&mut self.transcript, "\n\n");
            self.finish_turn("No reply received", Some(EMPTY_RESPONSE_MESSAGE.to_owned()));
        } else {
            self.finish_turn(RESPONSE_READY, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn whitespace_completion_records_a_visible_failure_without_a_fake_reply() {
        let mut state = OwnedChat {
            busy: true,
            reply: "\n  ".into(),
            transcript: "You\nHi\n\nAlphaCode\n".into(),
            turn_started_at: Some(Instant::now()),
            api_call_started_at: Some(Instant::now()),
            ..Default::default()
        };
        state.finish_response();
        assert!(!state.busy);
        assert!(state.reply.is_empty());
        assert!(state.transcript.contains(EMPTY_RESPONSE_MESSAGE));
        assert_eq!(state.error.as_deref(), Some(EMPTY_RESPONSE_MESSAGE));
        assert!(state.turn_started_at.is_none() && state.api_call_started_at.is_none());
    }

    #[test]
    fn text_and_image_completions_remain_successful() {
        for state in [
            OwnedChat {
                busy: true,
                reply: "Hello!".into(),
                ..Default::default()
            },
            OwnedChat {
                busy: true,
                generated_images: vec![serde_json::json!({"kind":"image"})],
                ..Default::default()
            },
        ] {
            let mut state = state;
            state.finish_response();
            assert!(!state.busy);
            assert!(state.error.is_none());
            assert_eq!(state.detail, "Response ready");
        }
    }
}
