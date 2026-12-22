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

/// Consecutive attempts against one surface that may return no new
/// evidence before the surface is converged (parked). The measured
/// failure was a credential-probe loop: dozens of submit cycles
/// against one verification endpoint, the response unchanged after
/// the first handful, and no stop rule — the class-level sweep
/// governor counts dispatched hypothesis tasks, not in-session
/// probe submits, so it never saw the loop. Eight repeats is past
/// the bounded probe set a verification endpoint legitimately
/// needs (empty / null / zero / repeat / cross-flow plus a few
/// shape variants) and well short of a brute-force sweep.
/// 25, matching the brief's plateau rule: 8 identical rejections is
/// inside legitimate variant sets (login type-juggling, reset
/// enumeration, token-endpoint matrices all return the same 401 shape
/// for >9 distinct payloads), so the old bound refused productive
/// probing and reopening required evidence from the refused surface.
pub const DEFAULT_NO_NEW_EVIDENCE_LIMIT: u32 = 25;

/// Control class under which a converged surface is recorded as an
/// [`ControlOutcome::Observation`]: the observation is "this surface
/// stopped teaching us anything", never a verdict about the control.
pub const PROBE_CONVERGENCE_CLASS: &str = "probe_convergence";

/// Per-surface probe-loop state: how many attempts were made and
/// how many consecutive ones returned evidence identical (after
/// normalisation) to the attempt before.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeStreak {
    /// Opaque surface key, e.g. `POST https://host.example/verify`.
    pub surface: String,
    /// Total attempts recorded against this surface.
    pub attempts: u32,
    /// Consecutive attempts whose evidence fingerprint matched the
    /// previous attempt's. Reset to zero by any new evidence.
    pub no_new_evidence_streak: u32,
    /// Normalised fingerprint of the most recent evidence.
    pub last_evidence_fingerprint: String,
    /// The streak reached [`DEFAULT_NO_NEW_EVIDENCE_LIMIT`]: further
    /// attempts are refused until the surface is reopened.
    pub converged: bool,
    /// What would reopen this surface, stated when it converged.
    #[serde(default)]
    pub reopen_condition: String,
}

/// What recording one probe attempt concluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeConvergence {
    /// New evidence, or the no-new-evidence streak is still within
    /// budget. The attempt may be followed by another.
    Continue {
        attempts: u32,
        no_new_evidence_streak: u32,
    },
    /// The streak exhausted its budget on this attempt (or the
    /// surface was already converged). Stop probing this surface;
    /// record the observation and park the lead as blocked until
    /// the reopen condition is met.
    Converged {
        attempts: u32,
        no_new_evidence_streak: u32,
        /// True only on the attempt that crossed the limit, so the
        /// caller parks/blocks exactly once.
        newly_converged: bool,
    },
}

/// Normalised evidence fingerprint for convergence comparison:
/// status plus body with volatile tokens (long hex, UUID-shaped,
/// timestamp-shaped) removed. Short numbers survive on purpose —
/// an attempts-remaining counter moving is new evidence, and the
/// streak must not converge while it is still moving. Request
/// contents never enter the fingerprint: varying the submitted
/// code is the loop, not evidence.
pub fn evidence_fingerprint(status: u16, body: Option<&str>) -> String {
    let mut normalised = String::with_capacity(256);
    normalised.push_str(&status.to_string());
    normalised.push('\n');
    for token in body.unwrap_or_default().split_whitespace() {
        let token = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
        let hex_run = token
            .chars()
            .filter(|c| c.is_ascii_hexdigit() || *c == '-')
            .count();
        let volatile = token.len() >= 16 && hex_run == token.len()
            || (token.contains('T') && token.contains(':') && token.len() >= 16);
        if !volatile {
            normalised.push_str(&token.to_ascii_lowercase());
            normalised.push(' ');
        }
        if normalised.len() >= 4096 {
            break;
        }
    }
    // FNV-1a: deterministic across restarts (the fingerprint is
    // persisted and compared after resume), no dependency needed.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalised.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The ledger itself: classification state plus budget accounting.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlLedger {
    records: BTreeMap<String, ControlRecord>,
    /// Attempts spent per (surface, class), including ones that ended `Invalid`.
    /// Distinct from `attempts` on a record so a flaky harness cannot hide cost.
    #[serde(default)]
    spend: BTreeMap<String, u32>,
    /// Probe-loop convergence state per surface. Persisted with the
    /// ledger so a resumed hunt inherits the stop, not a fresh
    /// budget for the same loop.
    #[serde(default)]
    probe_streaks: BTreeMap<String, ProbeStreak>,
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

    /// Record one probe attempt against `surface` and judge whether
    /// the surface has converged: [`DEFAULT_NO_NEW_EVIDENCE_LIMIT`]
    /// consecutive attempts returning the same evidence fingerprint
    /// means the surface stopped teaching anything, however the
    /// requests varied. Any attempt with a different fingerprint is
    /// new evidence and resets the streak. On convergence the
    /// surface is also recorded as an [`ControlOutcome::Observation`]
    /// under [`PROBE_CONVERGENCE_CLASS`] carrying the reopen
    /// condition, so the stop is in the ledger, not just in prose.
    pub fn record_probe_attempt(&mut self, surface: &str, fingerprint: &str) -> ProbeConvergence {
        let streak = self
            .probe_streaks
            .entry(surface.to_string())
            .or_insert_with(|| ProbeStreak {
                surface: surface.to_string(),
                attempts: 0,
                no_new_evidence_streak: 0,
                last_evidence_fingerprint: String::new(),
                converged: false,
                reopen_condition: String::new(),
            });
        streak.attempts = streak.attempts.saturating_add(1);
        if streak.converged {
            return ProbeConvergence::Converged {
                attempts: streak.attempts,
                no_new_evidence_streak: streak.no_new_evidence_streak,
                newly_converged: false,
            };
        }
        if streak.attempts > 1 && streak.last_evidence_fingerprint == fingerprint {
            streak.no_new_evidence_streak = streak.no_new_evidence_streak.saturating_add(1);
        } else {
            streak.no_new_evidence_streak = 0;
        }
        streak.last_evidence_fingerprint = fingerprint.to_string();
        let attempts = streak.attempts;
        let repeats = streak.no_new_evidence_streak;
        if repeats < DEFAULT_NO_NEW_EVIDENCE_LIMIT {
            return ProbeConvergence::Continue {
                attempts,
                no_new_evidence_streak: repeats,
            };
        }
        streak.converged = true;
        streak.reopen_condition = "new evidence for this surface (a changed response, a \
             fresh operator-supplied fixture such as a deliverable code channel or a \
             second owned account, or a changed surface revision) recorded and the \
             lead reopened on it"
            .to_string();
        let reopen_condition = streak.reopen_condition.clone();
        self.classify(
            surface.to_string(),
            PROBE_CONVERGENCE_CLASS,
            ControlOutcome::Observation,
            format!(
                "probe loop converged: {attempts} attempts, last {repeats} returned no \
                 new evidence; parked as blocked, not a verdict on the control. \
                 Reopen when: {reopen_condition}"
            ),
        );
        ProbeConvergence::Converged {
            attempts,
            no_new_evidence_streak: repeats,
            newly_converged: true,
        }
    }

    pub fn probe_streak(&self, surface: &str) -> Option<&ProbeStreak> {
        self.probe_streaks.get(surface)
    }

    /// Every surface currently converged (parked), for status and
    /// summary surfaces that must tell the operator/agent to stop.
    pub fn converged_surfaces(&self) -> Vec<&ProbeStreak> {
        self.probe_streaks
            .values()
            .filter(|streak| streak.converged)
            .collect()
    }

    /// Reopen a converged surface after its reopen condition was
    /// met (fresh evidence recorded, lead reopened). Clears the
    /// streak and the convergence observation so the surface gets a
    /// fresh, still-bounded budget. Returns false when the surface
    /// was not converged.
    pub fn clear_probe_convergence(&mut self, surface: &str) -> bool {
        let cleared = self
            .probe_streaks
            .remove(surface)
            .is_some_and(|streak| streak.converged);
        if cleared {
            self.records
                .remove(&ControlRecord::key(surface, PROBE_CONVERGENCE_CLASS));
        }
        cleared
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
    fn probe_loop_converges_after_no_new_evidence_budget() {
        let mut ledger = ControlLedger::new();
        let surface = "POST https://api.example.test/auth/verify";
        let same = evidence_fingerprint(401, Some("{\"error\":\"invalid code\"}"));
        // First attempt is evidence; the next repeats are not.
        assert!(matches!(
            ledger.record_probe_attempt(surface, &same),
            ProbeConvergence::Continue {
                no_new_evidence_streak: 0,
                ..
            }
        ));
        for _ in 1..DEFAULT_NO_NEW_EVIDENCE_LIMIT {
            assert!(matches!(
                ledger.record_probe_attempt(surface, &same),
                ProbeConvergence::Continue { .. }
            ));
        }
        assert_eq!(
            ledger.record_probe_attempt(surface, &same),
            ProbeConvergence::Converged {
                attempts: DEFAULT_NO_NEW_EVIDENCE_LIMIT + 1,
                no_new_evidence_streak: DEFAULT_NO_NEW_EVIDENCE_LIMIT,
                newly_converged: true,
            }
        );
        // Stays converged, and the observation with its reopen
        // condition is in the ledger — not a verdict on the control.
        assert!(matches!(
            ledger.record_probe_attempt(surface, &same),
            ProbeConvergence::Converged {
                newly_converged: false,
                ..
            }
        ));
        let record = ledger.get(surface, PROBE_CONVERGENCE_CLASS).unwrap();
        assert_eq!(record.outcome, ControlOutcome::Observation);
        assert!(record.reason.contains("Reopen when:"), "{}", record.reason);
        assert_eq!(ledger.converged_surfaces().len(), 1);
        assert!(!ledger.should_continue(surface, PROBE_CONVERGENCE_CLASS));
    }

    #[test]
    fn new_evidence_resets_the_convergence_streak() {
        let mut ledger = ControlLedger::new();
        let surface = "POST https://api.example.test/auth/verify";
        let rejected = evidence_fingerprint(401, Some("invalid code, 3 attempts remaining"));
        let counter_moved = evidence_fingerprint(401, Some("invalid code, 2 attempts remaining"));
        assert_ne!(rejected, counter_moved, "a moving counter is new evidence");
        for _ in 0..DEFAULT_NO_NEW_EVIDENCE_LIMIT {
            ledger.record_probe_attempt(surface, &rejected);
        }
        assert_eq!(
            ledger.record_probe_attempt(surface, &counter_moved),
            ProbeConvergence::Continue {
                attempts: DEFAULT_NO_NEW_EVIDENCE_LIMIT + 1,
                no_new_evidence_streak: 0,
            }
        );
        assert!(ledger.converged_surfaces().is_empty());
        // Volatile tokens do not fake new evidence.
        let a = evidence_fingerprint(401, Some("invalid code req 0123456789abcdef0123"));
        let b = evidence_fingerprint(401, Some("invalid code req fedcba9876543210fedc"));
        assert_eq!(a, b);
    }

    #[test]
    fn reopening_clears_convergence_and_its_observation() {
        let mut ledger = ControlLedger::new();
        let surface = "POST https://api.example.test/auth/verify";
        let same = evidence_fingerprint(403, Some("verification required"));
        for _ in 0..=DEFAULT_NO_NEW_EVIDENCE_LIMIT {
            ledger.record_probe_attempt(surface, &same);
        }
        assert_eq!(ledger.converged_surfaces().len(), 1);
        assert!(ledger.clear_probe_convergence(surface));
        assert!(ledger.converged_surfaces().is_empty());
        assert!(ledger.get(surface, PROBE_CONVERGENCE_CLASS).is_none());
        assert!(!ledger.clear_probe_convergence(surface));
        // A fresh budget, still bounded.
        assert!(matches!(
            ledger.record_probe_attempt(surface, &same),
            ProbeConvergence::Continue { attempts: 1, .. }
        ));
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
