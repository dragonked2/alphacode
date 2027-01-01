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
//! * `Deny` — refuse. The catastrophic tier still covers
//!   `rm -rf ~`, `rm -rf ~/.ssh`, `rm -rf /etc`, recursive destruction of
//!   system paths, and direct writes to device nodes. No justification
//!   and no environment opt-in unlocks it. The hunt-mode hardening
//!   rules that execute third-party code or leak operator secrets
//!   (H3 package install, H5 key access, H6 decoy-artifact execution)
//!   also deny here: in hunt mode the model's context contains
//!   attacker-controlled content, so a model-authored justification
//!   cannot be the thing that unlocks executing target-supplied code
//!   or printing the operator's keys. Those three unlock only on
//!   operator pre-authorization ([`ALLOW_HUNT_HARDENING_ENV`], set by
//!   the operator in the process environment before the hunt — never
//!   by model-supplied tool input). The landing-only hardening rules
//!   (H1 download-to-file, H2 clone) stay on the justification tier:
//!   bytes on disk are inert until executed, and execution is what
//!   H4/H6 deny.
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

/// Environment variable by which the *operator* pre-authorizes the
/// operator-only hunt-hardening rules (H3 package install, H5 key
/// access, H6 decoy-artifact execution) for a hunt.
///
/// Deliberately separate from [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`]: an
/// operator who pre-authorized the destructive `Confirm` tier for a
/// headless run did not thereby consent to the agent executing
/// target-supplied artifacts or reading operator keys, and silently
/// widening that earlier consent is exactly the failure this split
/// exists to prevent. A model-authored justification never substitutes
/// for this variable, and neither does the destructive-confirm opt-in.
/// It never unlocks the catastrophic tier (H4 pipe-to-shell included).
///
/// Accepted values are `1`, `true`, `yes` and `on` (case-insensitive);
/// anything else — including unset — means "not authorized".
pub const ALLOW_HUNT_HARDENING_ENV: &str = "ALPHACODE_ALLOW_HUNT_HARDENING";

fn env_flag_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Whether [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`] is set to an accepted value
/// in this process's environment.
fn confirm_explicitly_allowed_from_env() -> bool {
    env_flag_set(ALLOW_DESTRUCTIVE_CONFIRM_ENV)
}

/// Whether [`ALLOW_HUNT_HARDENING_ENV`] is set to an accepted value in
/// this process's environment.
fn hunt_hardening_preauthorized_from_env() -> bool {
    env_flag_set(ALLOW_HUNT_HARDENING_ENV)
}

/// The hunt-hardening rule id (`H3`, `H5`, `H6`) when a finding is one
/// of the operator-only rules: the ones whose act is executing
/// third-party code or leaking operator secrets, as opposed to merely
/// landing bytes on disk (H1/H2, justification tier) or the absolute
/// H4 deny. Findings carry their rule id as a `[Hn name]` reason
/// prefix (see `hardening`), which is the contract read here.
fn operator_only_hardening_rule(reason: &str) -> Option<&'static str> {
    ["H3", "H5", "H6"]
        .into_iter()
        .find(|rule| reason.starts_with(&format!("[{rule} ")))
}

/// Whether a finding is any hunt-hardening rule (H1-H6).
fn is_hardening_finding(reason: &str) -> bool {
    reason.starts_with("[H")
        && reason
            .as_bytes()
            .get(2)
            .is_some_and(|byte| byte.is_ascii_digit())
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
    /// allowed, where a denied one is not.
    Prompt { reason: String },
    /// Refuse. No justification unlocks this. The catastrophic tier is
    /// refused permanently; the operator-only hunt-hardening rules
    /// (H3/H5/H6) are refused unless the operator pre-authorized them
    /// with [`ALLOW_HUNT_HARDENING_ENV`], in which case the gate
    /// returns `Allow` instead of ever reaching this outcome.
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
/// The headless opt-in is read from [`ALLOW_DESTRUCTIVE_CONFIRM_ENV`]
/// and the operator hunt-hardening pre-authorization from
/// [`ALLOW_HUNT_HARDENING_ENV`]; callers that carry the equivalent
/// settings in their own configuration should call
/// [`gate_with_preauthorization`] instead.
pub fn gate(assessment: &RiskAssessment, justification: &Justification) -> GateOutcome {
    gate_with_preauthorization(
        assessment,
        justification,
        confirm_explicitly_allowed_from_env(),
        hunt_hardening_preauthorized_from_env(),
    )
}

/// Decide what to do with an assessed command, with an explicit headless
/// opt-in for the prompt tier and no operator hunt-hardening
/// pre-authorization.
///
/// `headless_opt_in` is the unattended-run equivalent of answering the
/// prompt in advance: when it is `true`, a `Confirm` command with a
/// concrete target runs without a justification. It has no effect on
/// the operator-only hunt-hardening rules (H3/H5/H6) or on
/// `Catastrophic`.
pub fn gate_with_headless_opt_in(
    assessment: &RiskAssessment,
    justification: &Justification,
    headless_opt_in: bool,
) -> GateOutcome {
    gate_with_preauthorization(assessment, justification, headless_opt_in, false)
}

/// Decide what to do with an assessed command, with explicit operator
/// pre-authorizations.
///
/// * `headless_opt_in` pre-answers the justification prompt tier
///   (destructive `Confirm`, H1/H2 hardening).
/// * `operator_hunt_preauthorized` is the operator's advance consent
///   to the operator-only hunt-hardening rules (H3 package install,
///   H5 key access, H6 decoy-artifact execution). Without it those
///   rules deny outright: a model-authored justification — which
///   attacker-controlled hunt content can supply verbatim — and the
///   destructive-confirm opt-in are both insufficient, by design.
///   With it, a command whose only concrete-target findings are those
///   rules runs; a command that *also* carries a destructive
///   `Confirm` finding still needs a justification or the headless
///   opt-in for that part, so one consent never silently covers the
///   other tier.
///
/// Neither flag unlocks `Catastrophic` (H4 pipe-to-shell included).
pub fn gate_with_preauthorization(
    assessment: &RiskAssessment,
    justification: &Justification,
    headless_opt_in: bool,
    operator_hunt_preauthorized: bool,
) -> GateOutcome {
    match assessment.level {
        RiskLevel::Safe | RiskLevel::Low => GateOutcome::Allow,
        RiskLevel::Confirm => {
            // Operator-only hardening first, before any justification
            // check: in hunt mode the justification is model-authored
            // text written with attacker-controlled content in
            // context, so letting it unlock executing target code or
            // reading operator keys would make the rule a speed bump
            // a prompt injection clears by writing 25 characters.
            let mut operator_only_rules: Vec<&str> = Vec::new();
            for finding in &assessment.findings {
                if let Some(rule) = operator_only_hardening_rule(&finding.reason)
                    && !operator_only_rules.contains(&rule)
                {
                    operator_only_rules.push(rule);
                }
            }
            if !operator_only_rules.is_empty() && !operator_hunt_preauthorized {
                return GateOutcome::Deny {
                    reason: format!(
                        "This command is blocked in hunt mode by hardening rule(s) {}: \
                         it would execute third-party code or expose operator \
                         secrets, and a model-authored `justification` cannot unlock \
                         that — hunt content is attacker-controlled and can supply \
                         the justification itself. The destructive-confirm opt-in \
                         ({ALLOW_DESTRUCTIVE_CONFIRM_ENV}) does not unlock it \
                         either.\n\n{}\n\
                         Route around it as the finding describes (probe to stdout, \
                         inspect artifacts statically, use already-installed tools, \
                         refer to operator secrets by name only). If the operator \
                         genuinely wants this class of action in this hunt, they \
                         set {ALLOW_HUNT_HARDENING_ENV}=1 in the environment \
                         before launching the hunt and the command is re-issued; \
                         there is no mid-hunt prompt to answer.",
                        operator_only_rules.join(", "),
                        assessment.explanation()
                    ),
                };
            }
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
            // Operator pre-authorization covers the hardening part
            // only. When every concrete-target finding is an
            // operator-only hardening rule, that consent is the whole
            // decision; a destructive finding riding along still goes
            // through the justification tier below.
            let hardening_only = has_concrete_target
                && assessment.findings.iter().all(|finding| {
                    finding.target.is_none()
                        || operator_only_hardening_rule(&finding.reason).is_some()
                });
            if !has_concrete_target
                || justification.is_substantive()
                || headless_opt_in
                || (operator_hunt_preauthorized && hardening_only)
            {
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
                // A hardening hold (H1 download, H2 clone) is not a
                // destruction hold; saying "destroy or overwrite" for
                // `curl -o evidence.html` misdescribes the act and
                // invites a justification answering the wrong question.
                let held_for = if assessment
                    .findings
                    .iter()
                    .any(|finding| is_hardening_finding(&finding.reason))
                {
                    format!(
                        "hunt-mode hardening flagged {target_summary} — bringing \
                         target-supplied artifacts onto disk unexamined"
                    )
                } else {
                    format!(
                        "it would destroy or overwrite {target_summary} — outside \
                         the working directory"
                    )
                };
                GateOutcome::Prompt {
                    reason: format!(
                        "This command is held for justification before it runs: \
                         {held_for}.\n\n{}\n\
                         If this is the work the user asked for, re-issue the same \
                         command with a substantive `justification` (at least \
                         {MIN_JUSTIFICATION_LEN} characters, naming the user request it \
                         serves, and the artifact/target). When the mission explicitly authorizes evidence preservation, pass the justification on the FIRST attempt — a bare \"yes\"/\"ok\" does not count). For a \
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
        // Operator hunt pre-authorization does not unlock it either
        // (H4 pipe-to-shell rides this tier).
        let outcome = gate_with_preauthorization(
            &assessment(RiskLevel::Catastrophic, Some("/home/tester")),
            &substantive(),
            true,
            true,
        );
        assert!(matches!(outcome, GateOutcome::Deny { .. }), "{outcome:?}");
    }

    fn hardening_assessment(rule: &str, target: &str) -> RiskAssessment {
        RiskAssessment {
            level: RiskLevel::Confirm,
            findings: vec![RiskFinding {
                level: RiskLevel::Confirm,
                reason: format!("[{rule} test-rule] flagged in hunt mode"),
                target: Some(target.to_string()),
            }],
        }
    }

    #[test]
    fn operator_only_hardening_denies_despite_justification_and_headless_opt_in() {
        // H3/H5/H6 execute third-party code or leak operator secrets.
        // In hunt mode the justification is model-authored with
        // attacker-controlled content in context, so it must not
        // unlock them; neither may the destructive-confirm opt-in,
        // which is a different consent.
        for rule in ["H3", "H5", "H6"] {
            let assessment = hardening_assessment(rule, "target");
            for (justification, headless) in [
                (substantive(), false),
                (Justification::default(), true),
                (substantive(), true),
            ] {
                let outcome =
                    gate_with_preauthorization(&assessment, &justification, headless, false);
                let GateOutcome::Deny { reason } = outcome else {
                    panic!("{rule} must deny without operator pre-authorization, got {outcome:?}");
                };
                assert!(reason.contains(rule), "{reason}");
                assert!(
                    reason.contains(ALLOW_HUNT_HARDENING_ENV),
                    "the denial must name the operator pre-authorization: {reason}"
                );
                assert!(
                    reason.contains("Route around"),
                    "the denial must carry a route-around: {reason}"
                );
            }
        }
    }

    #[test]
    fn operator_preauthorization_unlocks_only_the_hardening_part() {
        // Pre-authorized H6 alone runs without a justification.
        assert_eq!(
            gate_with_preauthorization(
                &hardening_assessment("H6", "./artifact"),
                &Justification::default(),
                false,
                true
            ),
            GateOutcome::Allow
        );
        // A destructive Confirm finding riding along still needs the
        // justification tier: hunt pre-authorization is not consent
        // to delete outside the working directory.
        let mut mixed = hardening_assessment("H6", "./artifact");
        mixed.findings.push(RiskFinding {
            level: RiskLevel::Confirm,
            reason: "targets a path outside the working directory".to_string(),
            target: Some("/outside/dir".to_string()),
        });
        assert!(matches!(
            gate_with_preauthorization(&mixed, &Justification::default(), false, true),
            GateOutcome::Prompt { .. }
        ));
        assert_eq!(
            gate_with_preauthorization(&mixed, &substantive(), false, true),
            GateOutcome::Allow
        );
    }

    #[test]
    fn landing_only_hardening_stays_on_the_justification_tier() {
        // H1/H2 land bytes on disk; execution is H4/H6's deny. A
        // substantive justification still releases them, and the
        // first attempt is held with hardening wording, not
        // destruction wording.
        for rule in ["H1", "H2"] {
            let assessment = hardening_assessment(rule, "artifact.bin");
            let outcome =
                gate_with_preauthorization(&assessment, &Justification::default(), false, false);
            let GateOutcome::Prompt { reason } = outcome else {
                panic!("{rule} first attempt must be held, got {outcome:?}");
            };
            assert!(reason.contains("hunt-mode hardening"), "{reason}");
            assert_eq!(
                gate_with_preauthorization(&assessment, &substantive(), false, false),
                GateOutcome::Allow
            );
        }
    }
}
