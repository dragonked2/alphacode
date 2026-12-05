//! One-key resume for a terminally failed local turn (v1.1.36 Pass 2, P-2).
use super::*;

impl App {
    /// Arm the one-key resume after a local turn fails terminally.
    ///
    /// The failed turn's transcript — the prompt, completed tool outputs, and
    /// any partial response preserved by the recovery path — is already
    /// persisted in the session, so resuming continues that exact state in
    /// place instead of routing the user through the session picker. Remote
    /// sessions resend through the server and are not armed here.
    pub(super) fn arm_failed_turn_resume(&mut self) {
        if self.is_remote {
            return;
        }
        self.failed_turn_resume = Some(FailedTurnResume {
            session_id: self.session.id.clone(),
        });
    }

    /// Resume the armed failed turn. Returns true when a resume was started.
    ///
    /// The arm is consumed either way: a stale arm (different session, or a
    /// turn already running) must never fire later against the wrong state.
    pub(super) fn resume_failed_turn(&mut self) -> Result<bool> {
        let Some(armed) = self.failed_turn_resume.take() else {
            return Ok(false);
        };
        if self.is_processing || armed.session_id != self.session.id {
            return Ok(false);
        }
        // If the failure preserved a partial assistant response, mark the
        // continuation exactly like the automatic partial resume does; with
        // no partial output the transcript already ends with the prompt (or
        // its tool results) and the turn simply re-runs.
        self.append_interrupted_continuation_reminder()?;
        self.last_stream_error = None;
        self.set_status_notice("Resuming failed turn");
        self.pending_turn = true;
        Ok(true)
    }
}
