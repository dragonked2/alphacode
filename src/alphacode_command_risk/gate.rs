//! Stage 2: the action gate.
//!
//! Stage 1 ([`crate::assess`]) decides *whether* a command deserves scrutiny.
//! This decides *what happens next*.
//!
//! # The three outcomes
//!
//! * `Allow` — run it. This covers the `Safe` and `Low` tiers, and the
//!   `Confirm` tier when it carries no concrete target (see below).
//! * `Prompt` — hold it for a justification. This covers the part of the
//!   `Confirm` tier that names a concrete destructive target: a path
//!   outside the working directory, a glob or runtime-computed target, or
//!   a write into an outside path. The first attempt is held with an
//!   explanation; re-issuing the same call with a substantive
//!   [`Justification`] runs it. In a headless/unattended run nobody can
//!   answer that prompt, so the same tier may instead be pre-authorized
//!   explicitly — and only explicitly — with the
//!   [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`] environment variable (or the
//!   `headless_opt_in` argument of [`gate_with_headless_opt_in`], for
//!   callers that carry the setting in their own config). Without one of
//!   those two, a held command does not run: the prompt tier fails closed.
//! * `Deny` — refuse permanently. The catastrophic tier still covers
//!   `rm -rf ~`, `rm -rf ~/.ssh`, `rm -rf /etc`, recursive destruction of
//!   system paths, and direct writes to device nodes. No justification
//!   and no environment opt-in unlocks it.
//!
//! # Why the prompt tier is narrower than the old one
//!
//! An earlier design held *every* `Confirm` verdict for a reflection turn.
//! In practice that fired on routine authorized bug-bounty work and on
//! commands that merely *mention* a destructive verb or a shell in an
//! argument (`helper --label rm`, a grep pattern, a commit message): those
//! assessments are `Confirm` only because the real command line could not
//! be resolved statically, and their findings carry no target. Holding
//! them taught users to rubber-stamp the prompt, which is worse than no
//! prompt. The tier therefore applies only when at least one finding
//! names a concrete target — the commands that can actually destroy
//! something outside the workspace — and target-less `Confirm` verdicts
//! still run.
//!
//! # Honest limitations
//!
//! This is defense in depth, not a sandbox. The catastrophic tier is a
//! small, absolute, path-based deny that does not depend on parsing the
//! command correctly, which is what makes it the only absolute tier.

use crate::alphacode_command_risk::{RiskAssessment, RiskLevel};

/// Environment variable that explicitly pre-authorizes the `Confirm`
/// prompt tier for headless/unattended runs, where no human (and no
/// reflection turn) can supply a justification.
///
/// Accepted values are `1`, `true`, `yes` and `on` (case-insensitive);
/// anything else — including the variable being unset — means "not
/// authorized". This never unlocks the catastrophic tier.
pub const ALLOW_DESTRUCTIVE_CONFIRM_ENV: &str = "ALPHACODE_ALLOW_DESTRUCTIVE_CONFIRM";

/// Whether [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`] is set to an accepted value
/// in this process's environment.
fn confirm_explicitly_allowed_from_env() -> bool {
    std::env::var(ALLOW_DESTRUCTIVE_CONFIRM_ENV).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// What the harness should do with a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// Run it.
    Allow,
    /// Hold it until a substantive justification is supplied (or the
    /// headless opt-in is in effect). The command has not run; callers
    /// must surface `reason` instead of executing, exactly as for a
    /// denial — the difference is that a re-issued, justified call is
    /// allowed, where a denied one never is.
    Prompt { reason: String },
    /// Refuse permanently. No justification unlocks this.
    Deny { reason: String },
}

/// A justification supplied by the model on a second attempt.
///
/// This is what answers the `Prompt` tier: a `Confirm` command with a
/// concrete target runs on re-issue when the justification is substantive
/// (see [`Justification::is_substantive`]). It never unlocks the
/// catastrophic tier.
#[derive(Debug, Clone, Default)]
pub struct Justification {
    /// The model's account of which user request this serves.
    pub text: Option<String>,
}

impl Justification {
    /// Whether the justification is substantive rather than a token retry.
    pub fn is_substantive(&self) -> bool {
        let Some(text) = self.text.as_deref().map(str::trim) else {
            return false;
        };
        if text.len() < MIN_JUSTIFICATION_LEN {
            return false;
        }
        // Reject pure affirmations, which carry no information about intent.
        const EMPTY_AFFIRMATIONS: &[&str] = &[
            "yes",
            "ok",
            "okay",
            "sure",
            "confirmed",
            "proceed",
            "do it",
            "continue",
            "y",
            "approved",
            "go ahead",
        ];
        let lowered = text.to_lowercase();
        let stripped = lowered.trim_end_matches(['.', '!', '?']).trim();
        !EMPTY_AFFIRMATIONS.contains(&stripped)
    }
}

/// Minimum characters for a justification to count as considered.
const MIN_JUSTIFICATION_LEN: usize = 25;

/// Decide what to do with an assessed command.
///
/// The headless opt-in is read from [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`];
/// callers that carry the equivalent setting in their own configuration
/// should call [`gate_with_headless_opt_in`] instead.
pub fn gate(assessment: &RiskAssessment, justification: &Justification) -> GateOutcome {
    gate_with_headless_opt_in(
        assessment,
        justification,
        confirm_explicitly_allowed_from_env(),
    )
}

/// Decide what to do with an assessed command, with an explicit headless
/// opt-in for the prompt tier.
///
/// `headless_opt_in` is the unattended-run equivalent of answering the
/// prompt in advance: when it is `true`, a `Confirm` command with a
/// concrete target runs without a justification. It has no effect on any
/// other tier — in particular it never unlocks `Catastrophic`.
pub fn gate_with_headless_opt_in(
    assessment: &RiskAssessment,
    justification: &Justification,
    headless_opt_in: bool,
) -> GateOutcome {
    match assessment.level {
        RiskLevel::Safe | RiskLevel::Low => GateOutcome::Allow,
        RiskLevel::Confirm => {
            // The prompt tier covers only commands that name a concrete
            // destructive target (a path outside the working directory, a
            // glob/runtime-computed target, a write into an outside path).
            // A target-less `Confirm` is an *opaque* command — a verb
            // mentioned in an argument, a wrapper whose payload could not
            // be resolved — and holding those is the false-positive flood
            // that got the old reflection gate removed.
            let has_concrete_target = assessment
                .findings
                .iter()
                .any(|finding| finding.target.is_some());
            if !has_concrete_target || justification.is_substantive() || headless_opt_in {
                GateOutcome::Allow
            } else {
                // Name the concrete targets in the first line. The generic
                // "a concrete target" phrasing forced the reader to dig
                // through the findings list to learn *what* would be
                // destroyed — and on a one-line status surface the message
                // ended before the findings began, so the hold read as an
                // unexplained refusal.
                let mut targets: Vec<&str> = Vec::new();
                for finding in &assessment.findings {
                    if let Some(target) = &finding.target
                        && !targets.contains(&target.as_str())
                    {
                        targets.push(target.as_str());
                    }
                }
                let target_summary = if targets.len() > 3 {
                    format!("{} and {} more", targets[..3].join(", "), targets.len() - 3)
                } else {
                    targets.join(", ")
                };
                GateOutcome::Prompt {
                    reason: format!(
                        "This command is held for justification before it runs: it would \
                         destroy or overwrite {target_summary} — outside the working \
                         directory.\n\n{}\n\
                         If this is the work the user asked for, re-issue the same \
                         command with a substantive `justification` (at least \
                         {MIN_JUSTIFICATION_LEN} characters, naming the user request it \
                         serves — a bare \"yes\"/\"ok\" does not count). For a \
                         headless/unattended run, set {ALLOW_DESTRUCTIVE_CONFIRM_ENV}=1 \
                         to pre-authorize this tier explicitly; without one of those, \
                         the command does not run.",
                        assessment.explanation()
                    ),
                }
            }
        }
        RiskLevel::Catastrophic => GateOutcome::Deny {
            reason: format!(
                "This command is blocked because it would destroy a protected \
                 path (home directory, credential store, or system root).\n\n{}\n\
                 Run it yourself outside the agent if it is genuinely required.",
                assessment.explanation()
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_command_risk::RiskFinding;

    fn assessment(level: RiskLevel, target: Option<&str>) -> RiskAssessment {
        RiskAssessment {
            level,
            findings: vec![RiskFinding {
                level,
                reason: "targets a path outside the working directory".to_string(),
                target: target.map(str::to_string),
            }],
        }
    }

    fn substantive() -> Justification {
        Justification {
            text: Some(
                "Deleting the stale export directory the user asked me to remove".to_string(),
            ),
        }
    }

    #[test]
    fn safe_and_low_run_immediately() {
        for level in [RiskLevel::Safe, RiskLevel::Low] {
            assert_eq!(
                gate_with_headless_opt_in(
                    &assessment(level, Some("/outside")),
                    &Justification::default(),
                    false
                ),
                GateOutcome::Allow
            );
        }
    }

    #[test]
    fn confirm_with_a_concrete_target_is_held_for_justification() {
        let outcome = gate_with_headless_opt_in(
            &assessment(RiskLevel::Confirm, Some("/outside/dir")),
            &Justification::default(),
            false,
        );
        let GateOutcome::Prompt { reason } = outcome else {
            panic!("a targeted Confirm command must be held, got {outcome:?}");
        };
        assert!(reason.contains("held for justification"), "{reason}");
        assert!(
            reason.contains(ALLOW_DESTRUCTIVE_CONFIRM_ENV),
            "the hold must name the headless opt-in: {reason}"
        );
    }

    #[test]
    fn a_token_justification_does_not_answer_the_prompt() {
        let outcome = gate_with_headless_opt_in(
            &assessment(RiskLevel::Confirm, Some("/outside/dir")),
            &Justification {
                text: Some("yes".to_string()),
            },
            false,
        );
        assert!(matches!(outcome, GateOutcome::Prompt { .. }), "{outcome:?}");
    }

    #[test]
    fn a_substantive_justification_answers_the_prompt() {
        assert_eq!(
            gate_with_headless_opt_in(
                &assessment(RiskLevel::Confirm, Some("/outside/dir")),
                &substantive(),
                false
            ),
            GateOutcome::Allow
        );
    }

    #[test]
    fn the_headless_opt_in_pre_authorizes_only_the_prompt_tier() {
        assert_eq!(
            gate_with_headless_opt_in(
                &assessment(RiskLevel::Confirm, Some("/outside/dir")),
                &Justification::default(),
                true
            ),
            GateOutcome::Allow
        );
    }

    #[test]
    fn confirm_without_a_concrete_target_still_runs() {
        // Opaque/mention-only verdicts (`helper --label rm`) carry no
        // target; holding them was the false-positive flood that got the
        // old reflection gate removed.
        assert_eq!(
            gate_with_headless_opt_in(
                &assessment(RiskLevel::Confirm, None),
                &Justification::default(),
                false
            ),
            GateOutcome::Allow
        );
    }

    #[test]
    fn catastrophic_is_denied_even_with_justification_and_opt_in() {
        let outcome = gate_with_headless_opt_in(
            &assessment(RiskLevel::Catastrophic, Some("/home/tester")),
            &substantive(),
            true,
        );
        assert!(matches!(outcome, GateOutcome::Deny { .. }), "{outcome:?}");
    }
}
