//! Anti-brute-force governor for format sweeps.
//!
//! Measured failure (AlphaBench post-mortem, 2026-12-08): a hunt
//! brute-forced token formats before anchoring one known-good sample —
//! ~19,600 requests across eight unanchored sweeps, zero solves, and one
//! false "HIT" line when 429s corrupted a detector. The correct method is
//! to get one accepted artifact first (or a differential oracle: the same
//! request with one byte changed), then narrow. This governor makes the
//! unanchored loop structurally impossible:
//!
//! * A sweep may not start until an anchor exists — a known-good sample
//!   of the artifact being derived, or a differential oracle that
//!   distinguishes a right guess from a wrong one.
//! * Once started, every attempt is scored for *differential signal*:
//!   the response must differ from the control in a way the hypothesis
//!   predicts (status family, body marker, timing band — anything the
//!   sweep's own oracle names). Attempts with no signal do not advance
//!   the hypothesis.
//! * After [`DEFAULT_SIGNALLESS_LIMIT`] consecutive signal-less attempts
//!   the sweep hard-stops. Resuming requires a new hypothesis (a new
//!   anchor, a new oracle, or a re-derived mechanism) — not another
//!   batch of the same candidates.
//!
//! The governor lives at the orchestration/hunt layer. It does not
//! touch the shared retry/backoff/rate-limit core (frozen).

use serde::{Deserialize, Serialize};

/// Consecutive signal-less attempts before the governor hard-stops a
/// sweep. Sixty is the post-mortem's number: if 60 candidates fail with
/// zero signal, the mechanism is wrong, not the candidate list.
pub const DEFAULT_SIGNALLESS_LIMIT: usize = 60;

/// What the governor says about the next attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GovernorVerdict {
    /// The attempt may proceed.
    Continue,
    /// The sweep must stop: the signal-less budget is exhausted.
    /// `resume_requires_new_hypothesis` is always true for this
    /// variant — the caller must re-derive the mechanism, not retry.
    HardStop,
}

/// Why a sweep is (not) allowed to start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SweepGate {
    /// An anchor or oracle is recorded; the sweep may start.
    Anchored { anchor: String },
    /// No anchor and no oracle: the sweep may not start. The message
    /// names what is missing.
    Unanchored { missing: String },
}

/// The governor for one format sweep: one hypothesis, one candidate
/// family, one oracle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SweepGovernor {
    /// What the sweep is deriving, e.g. "remember-me cookie format".
    pub hypothesis: String,
    /// Consecutive signal-less attempts before a hard stop.
    pub signalless_limit: usize,
    /// Attempts made since the last signal (or since the start).
    pub signalless_streak: usize,
    /// Total attempts recorded.
    pub attempts: usize,
    /// Total attempts that carried differential signal.
    pub signalled_attempts: usize,
    /// The anchor or oracle that justifies this sweep, if any.
    pub anchor: Option<String>,
    /// Whether the governor has hard-stopped this sweep.
    pub stopped: bool,
}

impl SweepGovernor {
    /// A governor for a sweep that has not anchored yet.
    pub fn new(hypothesis: impl Into<String>) -> Self {
        Self {
            hypothesis: hypothesis.into(),
            signalless_limit: DEFAULT_SIGNALLESS_LIMIT,
            signalless_streak: 0,
            attempts: 0,
            signalled_attempts: 0,
            anchor: None,
            stopped: false,
        }
    }

    /// Record the anchor that justifies the sweep: one accepted sample
    /// of the artifact, or the differential oracle that distinguishes a
    /// right guess from a wrong one. Without this the sweep may not
    /// start.
    pub fn set_anchor(&mut self, anchor: impl Into<String>) {
        self.anchor = Some(anchor.into());
    }

    /// Whether this sweep may start (or continue starting): an anchor
    /// or oracle is recorded.
    pub fn gate(&self) -> SweepGate {
        match &self.anchor {
            Some(anchor) => SweepGate::Anchored {
                anchor: anchor.clone(),
            },
            None => SweepGate::Unanchored {
                missing: format!(
                    "no known-good sample or differential oracle for '{}'; \
                     obtain one accepted artifact (or a one-byte-change oracle) \
                     before sweeping",
                    self.hypothesis
                ),
            },
        }
    }

    /// Record one attempt. `differential_signal` is true when the
    /// response differed from the control in a way the hypothesis
    /// predicts. Returns [`GovernorVerdict::HardStop`] once the
    /// signal-less budget is exhausted; further attempts stay stopped
    /// until [`SweepGovernor::reset_with_new_hypothesis`] is called.
    pub fn record_attempt(&mut self, differential_signal: bool) -> GovernorVerdict {
        if self.stopped {
            return GovernorVerdict::HardStop;
        }
        self.attempts += 1;
        if differential_signal {
            self.signalled_attempts += 1;
            self.signalless_streak = 0;
            GovernorVerdict::Continue
        } else {
            self.signalless_streak += 1;
            if self.signalless_streak >= self.signalless_limit {
                self.stopped = true;
                GovernorVerdict::HardStop
            } else {
                GovernorVerdict::Continue
            }
        }
    }

    /// Resume after a hard stop. The old anchor is discarded: the
    /// caller must supply the new hypothesis's anchor or oracle, and
    /// the attempt counters restart. A resume that re-uses the old
    /// anchor is the same sweep, not a new hypothesis.
    pub fn reset_with_new_hypothesis(&mut self, hypothesis: impl Into<String>) {
        self.hypothesis = hypothesis.into();
        self.anchor = None;
        self.signalless_streak = 0;
        self.attempts = 0;
        self.signalled_attempts = 0;
        self.stopped = false;
    }

    /// Attempts remaining before the governor hard-stops, assuming no
    /// further signal. Saturates at zero.
    pub fn attempts_remaining(&self) -> usize {
        self.signalless_limit.saturating_sub(self.signalless_streak)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unanchored_sweep_may_not_start() {
        let governor = SweepGovernor::new("remember-me cookie format");
        assert!(matches!(governor.gate(), SweepGate::Unanchored { .. }));
    }

    #[test]
    fn anchored_sweep_may_start() {
        let mut governor = SweepGovernor::new("remember-me cookie format");
        governor.set_anchor("one accepted cookie from /login, value starts with v1.");
        assert!(matches!(governor.gate(), SweepGate::Anchored { .. }));
    }

    #[test]
    fn sixty_signalless_attempts_hard_stop() {
        let mut governor = SweepGovernor::new("reset token derivation");
        governor.set_anchor("oracle: /forgot for a known account vs unknown");
        for _ in 0..DEFAULT_SIGNALLESS_LIMIT - 1 {
            assert_eq!(governor.record_attempt(false), GovernorVerdict::Continue);
        }
        assert_eq!(governor.record_attempt(false), GovernorVerdict::HardStop);
        assert!(governor.stopped);
        // Stays stopped: more attempts do not revive it.
        assert_eq!(governor.record_attempt(false), GovernorVerdict::HardStop);
        assert_eq!(governor.attempts_remaining(), 0);
    }

    #[test]
    fn signal_resets_the_streak() {
        let mut governor = SweepGovernor::new("reset token derivation");
        governor.set_anchor("oracle");
        for _ in 0..DEFAULT_SIGNALLESS_LIMIT - 1 {
            governor.record_attempt(false);
        }
        assert_eq!(governor.record_attempt(true), GovernorVerdict::Continue);
        assert_eq!(governor.signalless_streak, 0);
        assert_eq!(governor.attempts_remaining(), DEFAULT_SIGNALLESS_LIMIT);
        assert_eq!(governor.signalled_attempts, 1);
    }

    #[test]
    fn reset_requires_a_new_anchor() {
        let mut governor = SweepGovernor::new("reset token derivation");
        governor.set_anchor("oracle");
        for _ in 0..DEFAULT_SIGNALLESS_LIMIT {
            governor.record_attempt(false);
        }
        assert!(governor.stopped);
        governor.reset_with_new_hypothesis("reset token, different digest length");
        assert!(!governor.stopped);
        assert_eq!(governor.attempts, 0);
        assert!(matches!(governor.gate(), SweepGate::Unanchored { .. }));
    }

    #[test]
    fn custom_limit_is_honoured() {
        let mut governor = SweepGovernor::new("short sweep");
        governor.signalless_limit = 3;
        governor.set_anchor("oracle");
        assert_eq!(governor.record_attempt(false), GovernorVerdict::Continue);
        assert_eq!(governor.record_attempt(false), GovernorVerdict::Continue);
        assert_eq!(governor.record_attempt(false), GovernorVerdict::HardStop);
    }
}
