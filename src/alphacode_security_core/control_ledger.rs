//! Control classification ledger — "a working control is a result, not a mystery".
//!
//! Motivating failure (field session): roughly a sixth of a long assessment went
//! into *re-characterising* rate limiters that already demonstrably worked —
//! 30, 120, 240, 60 and 100-request batches against the same endpoint, each
//! followed by "did the window reset?" speculation. The limiter's behaviour was
//! never the question; the question was whether it could be *bypassed*. Once the
//! limit engaged, the control was `CONTROL_OK` and every further request was
//! pure waste, because a limiter that throttles correctly is not a finding.
//!
//! The same session also produced two near-miss false findings: a batch of 401s
//! that looked like MFA rejections but were actually `"Token has been revoked"`,
//! and an XFF "bypass" that was just the limiter window resetting. Both would
//! have been caught by a canary: a known-good request issued before and after
//! the block. A block whose canary fails is `INVALID`, never `NEGATIVE`.
//!
//! This module makes those two rules mechanical:
//!
//! * [`ControlLedger::classify`] turns an observation into exactly one of four
//!   states, and a `ControlWorks` verdict permanently caps the budget for that
//!   (surface, class) pair at zero.
//! * [`ControlLedger::canary`] gates a probe block: if the control request fails,
//!   the block's rows are marked invalid instead of being interpreted.
//!
//! Nothing here is target-specific. Surface keys are opaque strings chosen by the
//! caller (host, route, provider name); no engagement detail is baked in.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What an observation tells us about the security control under test.
///
/// These are deliberately *outcomes*, not beliefs. `ControlWorks` means the
/// protection did its job; `ControlBypassed` means it did not and there is a
/// candidate finding; `Finding` means the effect was demonstrated independently
/// of any control. A tool that merely failed is none of these — it is
/// [`Self::Invalid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlOutcome {
    /// The protection engaged as designed. **Not a finding.** Budget for this
    /// (surface, class) drops to zero.
    ControlWorks,
    /// The protection was defeated and the bypass is reproducible. Candidate
    /// finding; still requires an impact gate before it is reported.
    ControlBypassed,
    /// A security-relevant effect was demonstrated that is not a control
    /// bypass (e.g. a replay accepted twice). Candidate finding.
    Finding,
    /// The probe could not answer the question: stale session, canary failure,
    /// tool error, rate-limit noise, lockout. Must never be read as negative.
    Invalid,
    /// A benign fact worth recording that changes no decision (reset timing,
    /// header presence). Carries no budget and no follow-up.
    Observation,
}

impl ControlOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ControlWorks => "control_works",
            Self::ControlBypassed => "control_bypassed",
            Self::Finding => "finding",
            Self::Invalid => "invalid",
            Self::Observation => "observation",
        }
    }

    /// True when the outcome closes the question for this (surface, class).
    /// `ControlWorks` is terminal for budget purposes: the control does its job
    /// and chasing its behaviour further cannot produce a finding.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::ControlWorks | Self::Observation)
    }

    /// True when the outcome deserves escalation (impact gate, chaining).
    pub fn is_candidate(&self) -> bool {
        matches!(self, Self::ControlBypassed | Self::Finding)
    }

    /// True when the outcome may be treated as evidence about the target at all.
    /// Only `Invalid` is excluded; an `Invalid` block is a measurement failure,
    /// and treating it as `ControlWorks` fabricates a clean result.
    pub fn is_evidence(&self) -> bool {
        !matches!(self, Self::Invalid)
    }
}

/// One recorded classification.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlRecord {
    /// Opaque surface key, e.g. `POST /api/auth/login` or a provider name.
    pub surface: String,
    /// The control or vulnerability class under test, e.g. `rate_limit`.
    pub control_class: String,
    pub outcome: ControlOutcome,
    /// One-line justification a reviewer can read without the raw capture.
    pub reason: String,
    /// Attempts consumed before the classification was reached. Used to show
    /// how much budget a wrong hypothesis cost, never to gate a later verdict.
    pub attempts: u32,
    /// Server-reported remaining budget, when the target exposes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_reported: Option<i64>,
    /// Spend counter value at the moment this key first classified as
    /// `ControlWorks`; spend after that point is the waste metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_at_close: Option<u32>,
    pub timestamp: String,
}

impl ControlRecord {
    /// Stable composite key so the ledger can be a flat map.
    pub fn key(surface: &str, control_class: &str) -> String {
        format!("{surface}\u{1f}{control_class}")
    }
}

/// A canary result gating one probe block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanaryVerdict {
    /// The known-good request succeeded before and after the block.
    Valid,
    /// The known-good request failed at one or both ends. The block proves
    /// nothing about the target.
    Invalid,
    /// No canary was issued. Callers that require one must treat this as
    /// invalid; the ledger refuses to promote rows recorded without one.
    NotIssued,
}

impl CanaryVerdict {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }
}

/// The ledger itself: classification state plus budget accounting.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlLedger {
    records: BTreeMap<String, ControlRecord>,
    /// Attempts spent per (surface, class), including ones that ended `Invalid`.
    /// Distinct from `attempts` on a record so a flaky harness cannot hide cost.
    #[serde(default)]
    spend: BTreeMap<String, u32>,
}

impl ControlLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a classification. A later `ControlWorks` for the same key wins
    /// over an earlier `Invalid` (the harness recovered), but an earlier
    /// `ControlBypassed`/`Finding` is never overwritten by `ControlWorks` —
    /// a demonstrated effect outlives a later clean run against a possibly
    /// different backend instance.
    pub fn classify(
        &mut self,
        surface: impl Into<String>,
        control_class: impl Into<String>,
        outcome: ControlOutcome,
        reason: impl Into<String>,
    ) -> &ControlRecord {
        let surface = surface.into();
        let control_class = control_class.into();
        let key = ControlRecord::key(&surface, &control_class);
        let attempts = self.spend.get(&key).copied().unwrap_or(0);

        // Outcome strength is a lattice: a later classification may
        // only replace a record with one at least as strong. The old
        // guard protected candidates only, so a later `Invalid` (a
        // measurement failure) erased a proven `ControlWorks` and
        // reopened a closed question — contradicting the gap audit,
        // which refuses exactly that downgrade.
        fn strength(outcome: &ControlOutcome) -> u8 {
            match outcome {
                ControlOutcome::ControlBypassed | ControlOutcome::Finding => 4,
                ControlOutcome::ControlWorks => 3,
                ControlOutcome::Observation => 2,
                ControlOutcome::Invalid => 1,
            }
        }
        let existing = self.records.get(&key);
        let downgrade_blocked = existing
            .map(|e| strength(&outcome) < strength(&e.outcome))
            .unwrap_or(false);
        let spend_at_close = if outcome == ControlOutcome::ControlWorks {
            match existing {
                Some(e) if e.outcome == ControlOutcome::ControlWorks => e.spend_at_close,
                _ => Some(attempts),
            }
        } else {
            existing.and_then(|e| e.spend_at_close)
        };

        if !downgrade_blocked {
            self.records.insert(
                key.clone(),
                ControlRecord {
                    surface,
                    control_class,
                    outcome,
                    reason: reason.into(),
                    attempts,
                    remaining_reported: None,
                    spend_at_close,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                },
            );
        }
        &self.records[&key]
    }

    /// Attach the server-reported remaining budget to an existing record
    /// without changing its outcome.
    pub fn note_remaining(&mut self, surface: &str, control_class: &str, remaining: i64) -> bool {
        let key = ControlRecord::key(surface, control_class);
        match self.records.get_mut(&key) {
            Some(record) => {
                record.remaining_reported = Some(remaining);
                true
            }
            None => false,
        }
    }

    /// Charge one attempt against a (surface, class) pair. Call this for every
    /// request in a block, including the ones that end `Invalid`, so the spend
    /// reflects what was actually sent.
    pub fn charge_attempt(&mut self, surface: &str, control_class: &str) -> u32 {
        let key = ControlRecord::key(surface, control_class);
        let counter = self.spend.entry(key).or_insert(0);
        *counter = counter.saturating_add(1);
        *counter
    }

    pub fn attempts_spent(&self, surface: &str, control_class: &str) -> u32 {
        self.spend
            .get(&ControlRecord::key(surface, control_class))
            .copied()
            .unwrap_or(0)
    }

    pub fn get(&self, surface: &str, control_class: &str) -> Option<&ControlRecord> {
        self.records
            .get(&ControlRecord::key(surface, control_class))
    }

    /// Should the planner spend anything else on this question?
    ///
    /// Returns `false` the moment the control is proven to work. This is the
    /// rule that would have reclaimed the wasted batches: once `rate_limit`
    /// throttles correctly on a surface, there is nothing left to learn there.
    pub fn should_continue(&self, surface: &str, control_class: &str) -> bool {
        match self.get(surface, control_class) {
            None => true,
            Some(record) => !record.outcome.is_terminal() && !record.outcome.is_candidate(),
        }
    }

    /// Every candidate that still needs an impact gate, newest first.
    pub fn candidates(&self) -> Vec<&ControlRecord> {
        let mut out: Vec<&ControlRecord> = self
            .records
            .values()
            .filter(|r| r.outcome.is_candidate())
            .collect();
        out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        out
    }

    /// Facts that closed a question without being a finding. Useful for a
    /// "what we ruled out" section so a reviewer sees covered ground.
    pub fn closed(&self) -> Vec<&ControlRecord> {
        self.records
            .values()
            .filter(|r| r.outcome.is_terminal())
            .collect()
    }

    /// Records the harness could not measure. Non-empty means the report must
    /// not claim those surfaces were tested.
    pub fn invalid(&self) -> Vec<&ControlRecord> {
        self.records
            .values()
            .filter(|r| r.outcome == ControlOutcome::Invalid)
            .collect()
    }

    /// Total attempts spent on controls that were already known to work. This
    /// is the waste metric from the retrospective; it should trend to zero.
    /// Only spend *after* the key first closed as `ControlWorks` counts:
    /// the attempts that established the control works are the probing
    /// cost, not waste.
    pub fn wasted_attempts(&self) -> u32 {
        self.records
            .values()
            .filter(|r| r.outcome == ControlOutcome::ControlWorks)
            .map(|r| {
                let total = self
                    .spend
                    .get(&ControlRecord::key(&r.surface, &r.control_class))
                    .copied()
                    .unwrap_or(0);
                total.saturating_sub(r.spend_at_close.unwrap_or(total))
            })
            .sum()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// Gate a probe block on a canary.
///
/// The motivating bug: a block of MFA attempts returned 401s that were really
/// "token has been revoked". Interpreting them as MFA rejections produced a
/// false "no rate limit" conclusion. A canary before and after the block
/// distinguishes "the target said no" from "our session died".
#[derive(Clone, Debug)]
pub struct CanaryGate {
    surface: String,
    before: Option<bool>,
    after: Option<bool>,
}

impl CanaryGate {
    pub fn new(surface: impl Into<String>) -> Self {
        Self {
            surface: surface.into(),
            before: None,
            after: None,
        }
    }

    /// Record the pre-block canary. `ok` is whether a known-good request
    /// succeeded, not whether it returned 200 — a 404 on a known-good path is
    /// a failure.
    pub fn record_before(&mut self, ok: bool) -> &mut Self {
        self.before = Some(ok);
        self
    }

    /// Record the post-block canary.
    pub fn record_after(&mut self, ok: bool) -> &mut Self {
        self.after = Some(ok);
        self
    }

    pub fn verdict(&self) -> CanaryVerdict {
        match (self.before, self.after) {
            (Some(true), Some(true)) => CanaryVerdict::Valid,
            (None, _) | (_, None) => CanaryVerdict::NotIssued,
            _ => CanaryVerdict::Invalid,
        }
    }

    pub fn surface(&self) -> &str {
        &self.surface
    }

    /// Classify every row produced by this block.
    ///
    /// If the canary did not pass at both ends, the rows are recorded as
    /// `Invalid` with the harness reason — never as `ControlWorks` — so the
    /// report cannot claim a clean result from a broken measurement.
    pub fn apply(
        &self,
        ledger: &mut ControlLedger,
        control_class: &str,
        row_outcomes: impl IntoIterator<Item = (String, ControlOutcome, String)>,
    ) -> CanaryVerdict {
        let verdict = self.verdict();
        for (surface, outcome, reason) in row_outcomes {
            if verdict.is_valid() {
                ledger.classify(surface, control_class, outcome, reason);
            } else {
                let why = match verdict {
                    CanaryVerdict::Invalid => {
                        format!(
                            "canary failed on {} — measurement invalid, not negative",
                            surface
                        )
                    }
                    _ => format!("no canary issued on {} — row cannot be promoted", surface),
                };
                ledger.classify(surface, control_class, ControlOutcome::Invalid, why);
            }
        }
        verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_control_closes_budget() {
        let mut ledger = ControlLedger::new();
        ledger.charge_attempt("POST /login", "rate_limit");
        ledger.charge_attempt("POST /login", "rate_limit");
        assert!(ledger.should_continue("POST /login", "rate_limit"));

        ledger.classify(
            "POST /login",
            "rate_limit",
            ControlOutcome::ControlWorks,
            "429 after 5 attempts, per-IP budget reported as 0",
        );

        // The core rule: a limiter that throttles correctly ends the question.
        assert!(!ledger.should_continue("POST /login", "rate_limit"));
        // The two attempts above *established* that the control works —
        // probing cost, not waste. Only spend after the close is waste.
        assert_eq!(ledger.wasted_attempts(), 0);
        ledger.charge_attempt("POST /login", "rate_limit");
        ledger.charge_attempt("POST /login", "rate_limit");
        assert_eq!(ledger.wasted_attempts(), 2);
        assert!(ledger.candidates().is_empty());
    }

    #[test]
    fn invalid_outcome_keeps_question_open() {
        let mut ledger = ControlLedger::new();
        ledger.classify(
            "POST /login",
            "mfa",
            ControlOutcome::Invalid,
            "session token had been revoked",
        );
        assert!(ledger.should_continue("POST /login", "mfa"));
        assert_eq!(ledger.invalid().len(), 1);
    }

    #[test]
    fn invalid_never_downgrades_a_candidate() {
        let mut ledger = ControlLedger::new();
        ledger.classify(
            "POST /mfa/disable",
            "otp_replay",
            ControlOutcome::Finding,
            "same TOTP accepted twice within one step",
        );
        // A later flaky run must not erase the demonstrated effect.
        ledger.classify(
            "POST /mfa/disable",
            "otp_replay",
            ControlOutcome::ControlWorks,
            "second attempt rejected (different backend instance)",
        );
        assert_eq!(
            ledger
                .get("POST /mfa/disable", "otp_replay")
                .unwrap()
                .outcome,
            ControlOutcome::Finding
        );
    }

    #[test]
    fn canary_failure_marks_block_invalid() {
        let mut gate = CanaryGate::new("api");
        gate.record_before(false).record_after(false);
        let mut ledger = ControlLedger::new();
        let verdict = gate.apply(
            &mut ledger,
            "mfa",
            [(
                "POST /mfa/disable".to_string(),
                ControlOutcome::ControlWorks,
                "401 responses looked like rejections".to_string(),
            )],
        );
        assert_eq!(verdict, CanaryVerdict::Invalid);
        // The 401s were a dead session, not a working control.
        assert_eq!(
            ledger.get("POST /mfa/disable", "mfa").unwrap().outcome,
            ControlOutcome::Invalid
        );
        assert!(ledger.candidates().is_empty());
    }

    #[test]
    fn missing_canary_is_not_a_clean_result() {
        let mut gate = CanaryGate::new("api");
        gate.record_before(true); // never recorded after
        assert_eq!(gate.verdict(), CanaryVerdict::NotIssued);
        assert!(!gate.verdict().is_valid());
    }

    #[test]
    fn attempt_spend_includes_invalid_rows() {
        let mut ledger = ControlLedger::new();
        for _ in 0..120 {
            ledger.charge_attempt("POST /auth/login", "mfa_bruteforce");
        }
        ledger.classify(
            "POST /auth/login",
            "mfa_bruteforce",
            ControlOutcome::Invalid,
            "all 401s were 'Token has been revoked'",
        );
        assert_eq!(
            ledger.attempts_spent("POST /auth/login", "mfa_bruteforce"),
            120
        );
        assert_eq!(ledger.invalid().len(), 1);
        assert!(ledger.candidates().is_empty());
    }

    #[test]
    fn observation_carries_no_budget_and_no_follow_up() {
        let mut ledger = ControlLedger::new();
        ledger.classify(
            "GET /health",
            "header_presence",
            ControlOutcome::Observation,
            "HSTS present; not a finding",
        );
        assert!(!ledger.should_continue("GET /health", "header_presence"));
        assert!(ledger.candidates().is_empty());
        assert_eq!(ledger.closed().len(), 1);
    }

    #[test]
    fn bypass_is_a_candidate_not_a_close() {
        let mut ledger = ControlLedger::new();
        ledger.classify(
            "POST /withdraw",
            "kyc_gate",
            ControlOutcome::ControlBypassed,
            "klv:false account completed a withdraw",
        );
        assert_eq!(ledger.candidates().len(), 1);
        assert!(!ledger.should_continue("POST /withdraw", "kyc_gate"));
    }
}
