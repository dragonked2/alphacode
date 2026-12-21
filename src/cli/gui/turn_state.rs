//! Lifecycle of a prompt submitted from an owned desktop chat.

use super::{OwnedChat, append_reply};

pub(super) const RESPONSE_READY: &str = "Response ready";

const EMPTY_RESPONSE_MESSAGE: &str =
    "AlphaCode returned no reply. Check the selected model or try sending the prompt again.";

impl OwnedChat {
    pub(super) fn finish_turn(&mut self, detail: &str, error: Option<String>) {
        // Settle the turn timer from the real start boundary before it is
        // cleared: the frontend's elapsed readout switches from its live
        // tick to this exact duration and outcome (finished / cancelled /
        // failed) and never keeps ticking past a terminal state.
        if let Some(started) = self.turn_started_at {
            self.last_turn_duration_ms = Some(started.elapsed().as_millis() as u64);
        }
        self.last_turn_outcome = Some(if detail == "Interrupted" {
            "cancelled"
        } else if error.is_some() {
            "failed"
        } else {
            "finished"
        });
        self.busy = false;
        self.live_thinking.active = false;
        self.live_status_detail = None;
        self.input_request = None;
        self.turn_started_at = None;
        self.turn_started_epoch_ms = None;
        self.api_call_started_at = None;
        self.detail = detail.to_owned();
        self.error = error;
        self.notify_live_change();
    }

    /// A prompt that could not be delivered (or whose delivery could not be
    /// confirmed) is a failed turn, not an idle one: clearing `busy` alone
    /// left `detail` at "Connecting to AlphaCode…" / the previous turn's
    /// "Response ready" and `error` at `None`, so the frontend presented a
    /// prompt that never reached the server as a normally finished chat.
    pub(super) fn fail_prompt_delivery(&mut self, error: String) {
        self.finish_turn("Could not send prompt", Some(error));
    }

    /// Delivery neither confirmed nor refuted within the caller's budget.
    /// Unlike [`Self::fail_prompt_delivery`] this must not clear `busy`:
    /// the prompt may already be running server-side, and clearing busy
    /// would invite a duplicate submission while the turn's live events
    /// are still arriving. Keep the turn open, surface the uncertainty,
    /// and let the normal terminal event reconcile the state.
    pub(super) fn mark_prompt_delivery_unknown(&mut self, error: String) {
        self.busy = true;
        self.detail = "Delivery unconfirmed — checking the chat".to_string();
        self.error = Some(error);
        self.notify_live_change();
    }

    pub(super) fn finish_response(&mut self) {
        if self.reply.trim().is_empty() && self.generated_images.is_empty() {
            self.clear_reply_state();
            append_reply(&mut self.transcript, EMPTY_RESPONSE_MESSAGE);
            append_reply(&mut self.transcript, "\n\n");
            self.finish_turn("No reply received", Some(EMPTY_RESPONSE_MESSAGE.to_owned()));
        } else {
            self.finish_turn(RESPONSE_READY, None);
        }
    }
}

/// Whether a server `Error` event terminates the current turn.
///
/// The server emits exactly one terminal event per turn
/// (`turn_terminal_event`: `Done` on success, `Interrupted` on cancel, and
/// `Error` — carrying the turn's request id — on failure). An `Error` whose
/// id belongs to a different (e.g. control) request is not this turn's
/// outcome; the TUI makes the same distinction and leaves the active turn
/// running for it. Treating every `Error` as this turn's failure ended live
/// turns early, and treating a terminal rate-limit `Error` as a non-terminal
/// "Retrying" state left the GUI busy forever, because no `Done` ever
/// follows a terminal `Error`.
pub(super) fn error_ends_turn(event_id: u64, request_id: u64) -> bool {
    event_id == request_id
}

/// User-facing text for a terminal turn error. `retry_after_secs` is a hint
/// about when a *new* attempt may succeed, not evidence the server is still
/// retrying this turn, so it is surfaced as recovery detail on the failure
/// instead of being used to keep the turn in a running state.
pub(super) fn turn_error_message(message: &str, retry_after_secs: Option<u64>) -> String {
    match retry_after_secs.filter(|secs| *secs > 0) {
        Some(secs) => format!(
            "{message}\n\nTask preserved. Alphacode can continue automatically or retry after {secs}s."
        ),
        None => message.to_owned(),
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
    fn finish_turn_settles_exact_duration_and_terminal_outcome() {
        let mut state = OwnedChat::default();
        state.mark_turn_started();
        assert!(state.turn_started_epoch_ms.is_some());
        assert!(state.last_turn_duration_ms.is_none());
        state.turn_started_at = Some(Instant::now() - std::time::Duration::from_secs(65));
        state.finish_turn(
            "Interrupted",
            Some("The response was interrupted before it finished.".into()),
        );
        assert_eq!(state.last_turn_outcome, Some("cancelled"));
        assert!(state.last_turn_duration_ms.is_some_and(|ms| ms >= 64_900));
        assert!(state.turn_started_at.is_none());
        assert!(state.turn_started_epoch_ms.is_none());

        let mut failed = OwnedChat {
            turn_started_at: Some(Instant::now()),
            ..Default::default()
        };
        failed.finish_turn("Response failed", Some("provider error".into()));
        assert_eq!(failed.last_turn_outcome, Some("failed"));
        assert!(failed.last_turn_duration_ms.is_some());
    }

    #[test]
    fn undelivered_prompt_is_a_failure_not_a_completion() {
        // Even when the previous turn ended in "Response ready", a prompt
        // that never reached the server must not inherit that success state.
        let mut state = OwnedChat {
            busy: true,
            detail: RESPONSE_READY.into(),
            ..Default::default()
        };
        state.fail_prompt_delivery("connection closed".into());
        assert!(!state.busy);
        assert_eq!(state.detail, "Could not send prompt");
        assert_eq!(state.error.as_deref(), Some("connection closed"));
        assert_ne!(state.detail, RESPONSE_READY);
    }

    #[test]
    fn unconfirmed_delivery_keeps_busy_for_reconciliation() {
        let mut state = OwnedChat {
            busy: true,
            detail: "Connecting to AlphaCode…".into(),
            ..Default::default()
        };
        state.mark_prompt_delivery_unknown("unconfirmed".into());
        assert!(state.busy, "unknown delivery must not invite a resubmit");
        assert_eq!(state.error.as_deref(), Some("unconfirmed"));
        // The terminal event still reconciles it like any other turn.
        state.finish_turn(RESPONSE_READY, None);
        assert!(!state.busy);
        assert!(state.error.is_none());
    }

    #[test]
    fn only_the_turns_own_error_ends_it_and_retry_after_is_recovery_detail() {
        assert!(error_ends_turn(7, 7));
        assert!(!error_ends_turn(9, 7));
        assert_eq!(turn_error_message("boom", None), "boom");
        assert_eq!(turn_error_message("boom", Some(0)), "boom");
        assert_eq!(
            turn_error_message("rate limited", Some(30)),
            "rate limited\n\nTask preserved. Alphacode can continue automatically or retry after 30s."
        );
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
