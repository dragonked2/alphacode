//! Evidence-first hypothesis prioritization: the "priority function" from the
//! elite-hunting doctrine.
//!
//! A hunt that spreads effort evenly across surfaces of very different yield
//! wastes its budget on low-value breadth and reaches the stateful flows (where
//! findings actually concentrate) last. This module scores each candidate
//! hypothesis by *expected information gain per unit cost* and returns a ranked
//! queue where every ordering decision is explainable.
//!
//! Two rules are baked in, matching the doctrine:
//!
//! * **Scoring is ordering, never suppression.** Every hypothesis stays in the
//!   queue; a low score defers work, it does not delete the hypothesis.
//! * **No oracle, no budget.** A hypothesis without a success oracle scores
//!   exactly zero — it is inadmissible, because an experiment that cannot
//!   discriminate the claim is a hobby, not a test.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Priority = (Impact × Reachability × StateSufficiency × EvidenceYield)
///            / (Cost + SetupDebt), then hard multipliers.
///
/// All sub-scores are clamped to their documented ranges before use, so a
/// malformed caller cannot produce a NaN or negative priority that corrupts the
/// ordering.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriorityInputs {
    /// Business impact if true: 1–5 (funds/ATO=5, authz=4, PII=4, info=1–2).
    pub impact: f64,
    /// Is the precondition attacker-reachable in production? 0–1.
    pub reachability: f64,
    /// 1.0 = testable with owned fixtures only; lower means missing fixtures.
    pub state_sufficiency: f64,
    /// Does a single experiment discriminate the hypothesis? 0–1.
    pub evidence_yield: f64,
    /// Requests + wall-clock + setup burden, 0–1.
    pub cost: f64,
    /// Harness changes required before this can run, 0–1.
    pub setup_debt: f64,
    /// Touches authn/authz/session/money state (×1.5 hard multiplier).
    pub touches_state: bool,
    /// The class is already CONTROL_OK on this surface (×0.3 hard multiplier).
    pub control_ok: bool,
    /// A concrete success oracle exists. Without one the score is zero.
    pub has_oracle: bool,
}

impl Default for PriorityInputs {
    fn default() -> Self {
        Self {
            impact: 1.0,
            reachability: 0.5,
            state_sufficiency: 0.5,
            evidence_yield: 0.5,
            cost: 0.5,
            setup_debt: 0.0,
            touches_state: false,
            control_ok: false,
            has_oracle: false,
        }
    }
}

fn clamp01(value: f64) -> f64 {
    if value.is_nan() {
        return 0.0;
    }
    value.clamp(0.0, 1.0)
}

/// A scored hypothesis in the ranked queue, with the rationale for its position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoredHypothesis {
    pub id: String,
    pub score: f64,
    /// Human-readable reason this hypothesis sits where it does, e.g.
    /// "no oracle ⇒ inadmissible" or "control already OK ⇒ deprioritized".
    pub rationale: Cow<'static, str>,
    /// True when the hypothesis must not be scheduled (no oracle).
    pub inadmissible: bool,
}

/// Compute the priority score for one hypothesis.
///
/// Returns `(score, inadmissible)`. A hypothesis without an oracle is
/// inadmissible and scores `0.0` regardless of its other inputs.
pub fn score(inputs: &PriorityInputs) -> (f64, bool) {
    if !inputs.has_oracle {
        return (0.0, true);
    }

    // NaN-safe, unlike a bare clamp: a NaN impact used to flow through
    // and silently bottom-rank the hypothesis with inadmissible=false.
    let impact = if inputs.impact.is_finite() {
        inputs.impact.clamp(1.0, 5.0)
    } else {
        1.0
    };
    let reachability = clamp01(inputs.reachability);
    let state_sufficiency = clamp01(inputs.state_sufficiency);
    let evidence_yield = clamp01(inputs.evidence_yield);
    let cost = clamp01(inputs.cost);
    let setup_debt = clamp01(inputs.setup_debt);

    // Floor each multiplicative factor: a pure product collapses to an
    // indistinguishable 0.0 whenever any single estimate is 0, leaving a
    // large zero-tie band that ranks only by id. A 5% floor keeps weak
    // hypotheses low but *ordered*, so the queue still discriminates.
    let floor = |x: f64| 0.05 + 0.95 * x;
    let numerator = impact * floor(reachability) * floor(state_sufficiency) * floor(evidence_yield);
    // Denominator is floored so a zero-cost, zero-debt hypothesis cannot divide
    // by zero; the floor keeps the score finite and bounded.
    let denominator = (cost + setup_debt).max(0.1);
    let mut value = numerator / denominator;

    if inputs.touches_state {
        value *= 1.5;
    }
    if inputs.control_ok {
        value *= 0.3;
    }

    // Guard against non-finite results from extreme (but clamped) inputs.
    if !value.is_finite() {
        value = 0.0;
    }
    (value, false)
}

/// Score and rank a batch of hypotheses, highest priority first.
///
/// Inadmissible hypotheses (no oracle) are retained at the bottom of the queue
/// with `inadmissible = true` so the caller can see what was excluded and why —
/// scoring never silently drops a hypothesis.
pub fn rank(items: Vec<(String, PriorityInputs)>) -> Vec<ScoredHypothesis> {
    let mut scored: Vec<ScoredHypothesis> = items
        .into_iter()
        .map(|(id, inputs)| {
            let (value, inadmissible) = score(&inputs);
            let rationale = if inadmissible {
                Cow::Borrowed("no success oracle ⇒ inadmissible (score 0)")
            } else if inputs.control_ok {
                Cow::Borrowed("control already OK on this surface ⇒ deprioritized (×0.3)")
            } else if inputs.touches_state {
                Cow::Borrowed("touches authn/authz/session/money state (×1.5)")
            } else {
                Cow::Borrowed("scored by expected information gain per unit cost")
            };
            ScoredHypothesis {
                id,
                score: value,
                rationale,
                inadmissible,
            }
        })
        .collect();

    // Stable sort: admissible first by descending score, inadmissible last,
    // ties broken by id for deterministic output across runs.
    scored.sort_by(|a, b| {
        a.inadmissible
            .cmp(&b.inadmissible)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    scored
}

/// Serialize the admissible top twelve; the full queue remains available via rank.
pub fn top_queue_json(items: Vec<(String, PriorityInputs)>) -> Result<String, serde_json::Error> {
    let queue: Vec<_> = rank(items)
        .into_iter()
        .filter(|item| !item.inadmissible)
        .take(12)
        .collect();
    serde_json::to_string_pretty(&queue)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admissible() -> PriorityInputs {
        PriorityInputs {
            impact: 4.0,
            reachability: 1.0,
            state_sufficiency: 1.0,
            evidence_yield: 1.0,
            cost: 0.25,
            setup_debt: 0.0,
            touches_state: false,
            control_ok: false,
            has_oracle: true,
        }
    }

    #[test]
    fn no_oracle_is_inadmissible_and_scores_zero() {
        let mut inputs = admissible();
        inputs.has_oracle = false;
        inputs.impact = 5.0;
        let (value, inadmissible) = score(&inputs);
        assert_eq!(value, 0.0);
        assert!(inadmissible);
    }

    #[test]
    fn state_touching_hypothesis_outranks_equivalent_stateless_one() {
        let mut stateful = admissible();
        stateful.touches_state = true;
        let stateless = admissible();
        let (stateful_score, _) = score(&stateful);
        let (stateless_score, _) = score(&stateless);
        assert!(stateful_score > stateless_score);
        assert!((stateful_score - stateless_score * 1.5).abs() < 1e-9);
    }

    #[test]
    fn control_ok_is_deprioritized_by_point_three() {
        let mut control_ok = admissible();
        control_ok.control_ok = true;
        let fresh = admissible();
        let (ok_score, _) = score(&control_ok);
        let (fresh_score, _) = score(&fresh);
        assert!((ok_score - fresh_score * 0.3).abs() < 1e-9);
    }

    #[test]
    fn higher_cost_lowers_score() {
        let mut cheap = admissible();
        cheap.cost = 0.1;
        let mut expensive = admissible();
        expensive.cost = 0.9;
        assert!(score(&cheap).0 > score(&expensive).0);
    }

    #[test]
    fn rank_orders_admissible_first_and_is_deterministic() {
        let mut low = admissible();
        low.impact = 2.0;
        let mut high = admissible();
        high.impact = 5.0;
        let mut no_oracle = admissible();
        no_oracle.has_oracle = false;

        let ranked = rank(vec![
            ("low".into(), low),
            ("no_oracle".into(), no_oracle),
            ("high".into(), high),
        ]);
        assert_eq!(ranked[0].id, "high");
        assert_eq!(ranked[1].id, "low");
        assert_eq!(ranked[2].id, "no_oracle");
        assert!(ranked[2].inadmissible);
        // Determinism: a second identical call yields identical order.
        let again = rank(vec![
            ("low".into(), admissible()),
            ("high".into(), admissible()),
        ]);
        let reordered = rank(vec![
            ("high".into(), admissible()),
            ("low".into(), admissible()),
        ]);
        assert_eq!(
            again.iter().map(|item| &item.id).collect::<Vec<_>>(),
            reordered.iter().map(|item| &item.id).collect::<Vec<_>>(),
        );
        assert_ne!(again[0].id, again[1].id);
    }

    #[test]
    fn malformed_inputs_never_produce_nan() {
        let mut inputs = admissible();
        inputs.cost = f64::NAN;
        inputs.setup_debt = f64::NAN;
        inputs.reachability = f64::NAN;
        let (value, inadmissible) = score(&inputs);
        assert!(value.is_finite());
        assert!(!inadmissible);
    }
}
