//! Reasoning mindset as wired state: hypothesis ledger with Bayesian
//! belief updating, uncertainty calibration, adversarial self-critique,
//! plan decomposition, failure reflection, and a learning loop.
//!
//! The design rule is the same as the hunt graph/control plane: *state
//! decides, not model prose.* A hypothesis carries a numeric prior and
//! every piece of evidence moves its posterior by log-odds arithmetic;
//! a claim is verified only through the evidence gate plus a recorded
//! adversarial critique; the next step is selected by ranked expected
//! value with an exploration bonus, inside authorized scope.
//!
//! Nothing here limits work: no budget reserve, no caps, no throttles,
//! no pacing. Ranking returns the full ordered list; exploration bonus
//! grows for unvisited directions. Scope/proof gates stay because they
//! are correctness, not limiters. This module makes no claim of general
//! intelligence — it is deterministic bookkeeping that makes reasoning
//! auditable, calibrated, and reusable across workers and restarts.

use super::hunt_control::{BindingVerdict, PoeLevel};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Hypothesis ledger + Bayesian belief updating
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisStatus {
    Open,
    Confirmed,
    Refuted,
    /// Explicitly unknown: evidence is insufficient either way. Recording
    /// abstention is a first-class outcome, not a failure to decide.
    Abstained,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidenceUpdate {
    /// Log-likelihood ratio in milli-nats: positive supports the
    /// hypothesis, negative refutes it. 1000 ≈ e:1 odds movement.
    pub log_lr_milli: i64,
    pub source: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hypothesis {
    pub id: u64,
    pub title: String,
    /// Class tag for the learning loop (e.g. "idor", "sqli", "ssrf").
    pub class: String,
    /// Prior probability in basis points (1..=9999), before evidence.
    pub prior_bp: u32,
    /// Expected impact if true, 0..=100 (operator/model estimate).
    pub impact: u32,
    /// Relative effort to test, >=1. Used only to rank, never to block.
    pub effort: u32,
    pub status: HypothesisStatus,
    pub updates: Vec<EvidenceUpdate>,
    /// Posterior (bp) frozen at resolution, for calibration scoring.
    pub resolved_posterior_bp: Option<u32>,
}

impl Hypothesis {
    /// Posterior probability in basis points: prior odds multiplied by
    /// every evidence likelihood ratio, in log space for stability.
    pub fn posterior_bp(&self) -> u32 {
        let prior = (self.prior_bp.clamp(1, 9999) as f64) / 10_000.0;
        let mut log_odds = (prior / (1.0 - prior)).ln();
        for update in &self.updates {
            log_odds += update.log_lr_milli as f64 / 1000.0;
        }
        let p = 1.0 / (1.0 + (-log_odds).exp());
        ((p * 10_000.0).round() as i64).clamp(1, 9999) as u32
    }

    /// Uncertainty width in bp: widest near 50%, narrowed by independent
    /// evidence count. Advisory only — it never gates dispatch.
    pub fn uncertainty_bp(&self) -> u32 {
        let p = self.posterior_bp() as f64 / 10_000.0;
        let base = 4.0 * p * (1.0 - p); // 1.0 at p=0.5, 0 at extremes
        let shrink = 1.0 / (1.0 + self.updates.len() as f64).sqrt();
        (base * shrink * 10_000.0).round() as u32
    }

    /// Expected value rank key: posterior × impact / effort. Ranking
    /// only; every open hypothesis stays dispatchable.
    pub fn expected_value(&self) -> f64 {
        (self.posterior_bp() as f64 / 10_000.0) * self.impact as f64 / self.effort.max(1) as f64
    }
}

// ---------------------------------------------------------------------------
// Adversarial self-critique + proof-before-claim
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Critique {
    pub finding_id: String,
    /// Alternative explanations considered (e.g. "own-account only",
    /// "cached response", "WAF block page, not app logic").
    pub alternatives: Vec<String>,
    /// Each alternative explicitly ruled out by a named observation.
    pub alternatives_ruled_out: Vec<String>,
    pub control_tested: bool,
    pub scope_rechecked: bool,
    pub impact_on_other_users_shown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimVerdict {
    Verified,
    /// Proof-before-claim gate: reasons the claim may not be reported
    /// as verified yet. The finding stays a lead and work continues.
    LeadOnly(Vec<String>),
}

/// A finding may be claimed verified only when the evidence binding is
/// verified-grade AND an adversarial critique exists: at least one
/// alternative explanation considered and ruled out, scope rechecked.
/// This is a correctness gate on claims, never a limit on testing.
pub fn claim_verdict(binding: &BindingVerdict, critique: Option<&Critique>) -> ClaimVerdict {
    let mut reasons = Vec::new();
    if !binding.is_verified() {
        reasons.push(format!(
            "evidence binding is {} with {} defect(s); verbatim/differential proof required",
            binding.poe.as_str(),
            binding.defects.len()
        ));
    }
    match critique {
        None => reasons.push("no adversarial critique recorded".to_string()),
        Some(c) => {
            if c.alternatives.is_empty() {
                reasons.push("no alternative explanation considered".to_string());
            }
            if c.alternatives_ruled_out.is_empty() {
                reasons.push("no alternative explanation ruled out by observation".to_string());
            }
            if !c.scope_rechecked {
                reasons.push("scope not rechecked against program rules".to_string());
            }
            if binding.poe < PoeLevel::Differential && !c.control_tested {
                reasons
                    .push("no control/baseline tested and proof is not differential".to_string());
            }
        }
    }
    if reasons.is_empty() {
        ClaimVerdict::Verified
    } else {
        ClaimVerdict::LeadOnly(reasons)
    }
}

// ---------------------------------------------------------------------------
// Plan decomposition + autonomous next-step selection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Active,
    Done,
    /// Tried and failed; reflection lesson should reference this step.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: u64,
    pub title: String,
    pub depends_on: Vec<u64>,
    /// Asset key this step acts on, for scope filtering at selection.
    pub asset_key: Option<String>,
    pub hypothesis_id: Option<u64>,
    pub status: StepStatus,
    /// Times this direction has been visited (exploration accounting).
    pub visits: u64,
    /// Mean observed reward (information gained), milli-units.
    pub mean_reward_milli: i64,
}

// ---------------------------------------------------------------------------
// Failure reflection + learning loop
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCause {
    WrongAssumption,
    MissingPrerequisite,
    ToolOrTransport,
    ScopeOrAuthGate,
    TargetBehavior,
    ModelError,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lesson {
    pub id: u64,
    pub cause: FailureCause,
    pub what_failed: String,
    pub lesson: String,
    /// Tags (class/asset/tool) this lesson applies to.
    pub applies_to: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassStats {
    pub resolved: u64,
    pub confirmed: u64,
}

impl ClassStats {
    /// Empirical prior (bp) from resolved outcomes, Laplace-smoothed.
    /// Feeds new hypotheses of the same class: the learning loop.
    pub fn empirical_prior_bp(&self) -> u32 {
        let p = (self.confirmed as f64 + 1.0) / (self.resolved as f64 + 2.0);
        ((p * 10_000.0).round() as i64).clamp(1, 9999) as u32
    }
}

// ---------------------------------------------------------------------------
// The mindset state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HuntMindset {
    hypotheses: BTreeMap<u64, Hypothesis>,
    critiques: BTreeMap<String, Critique>,
    steps: BTreeMap<u64, PlanStep>,
    lessons: Vec<Lesson>,
    class_stats: BTreeMap<String, ClassStats>,
    next_hypothesis: u64,
    next_step: u64,
    next_lesson: u64,
    total_step_visits: u64,
}

impl HuntMindset {
    pub fn new() -> Self {
        Self::default()
    }

    // -- hypotheses ---------------------------------------------------------

    /// Add a hypothesis. `prior_bp: None` uses the learned empirical
    /// prior for its class (5000 bp before any outcomes exist).
    pub fn add_hypothesis(
        &mut self,
        title: &str,
        class: &str,
        prior_bp: Option<u32>,
        impact: u32,
        effort: u32,
    ) -> u64 {
        let class = class.trim().to_ascii_lowercase();
        let prior_bp = prior_bp
            .unwrap_or_else(|| {
                self.class_stats
                    .get(&class)
                    .map(|s| s.empirical_prior_bp())
                    .unwrap_or(5000)
            })
            .clamp(1, 9999);
        self.next_hypothesis += 1;
        let id = self.next_hypothesis;
        self.hypotheses.insert(
            id,
            Hypothesis {
                id,
                title: title.trim().to_string(),
                class,
                prior_bp,
                impact,
                effort: effort.max(1),
                status: HypothesisStatus::Open,
                updates: Vec::new(),
                resolved_posterior_bp: None,
            },
        );
        id
    }

    pub fn hypothesis(&self, id: u64) -> Option<&Hypothesis> {
        self.hypotheses.get(&id)
    }

    /// Record evidence and move the posterior. Returns the new posterior
    /// bp, or None for an unknown/resolved hypothesis.
    pub fn record_evidence(
        &mut self,
        id: u64,
        log_lr_milli: i64,
        source: &str,
        note: &str,
    ) -> Option<u32> {
        let h = self.hypotheses.get_mut(&id)?;
        if h.status != HypothesisStatus::Open {
            return None;
        }
        h.updates.push(EvidenceUpdate {
            log_lr_milli,
            source: source.to_string(),
            note: note.to_string(),
        });
        Some(h.posterior_bp())
    }

    /// Resolve a hypothesis; freezes the posterior for calibration and
    /// feeds the class learning loop. Abstention is recorded but does
    /// not count as a resolved outcome for priors/Brier.
    pub fn resolve_hypothesis(&mut self, id: u64, outcome: HypothesisStatus) -> bool {
        let Some(h) = self.hypotheses.get_mut(&id) else {
            return false;
        };
        if h.status != HypothesisStatus::Open || outcome == HypothesisStatus::Open {
            return false;
        }
        h.status = outcome;
        h.resolved_posterior_bp = Some(h.posterior_bp());
        if outcome != HypothesisStatus::Abstained {
            let stats = self.class_stats.entry(h.class.clone()).or_default();
            stats.resolved += 1;
            if outcome == HypothesisStatus::Confirmed {
                stats.confirmed += 1;
            }
        }
        true
    }

    /// All open hypotheses, best expected value first. Full list —
    /// ranking advises, it never caps or blocks dispatch.
    pub fn ranked_hypotheses(&self) -> Vec<&Hypothesis> {
        let mut open: Vec<&Hypothesis> = self
            .hypotheses
            .values()
            .filter(|h| h.status == HypothesisStatus::Open)
            .collect();
        open.sort_by(|a, b| {
            b.expected_value()
                .partial_cmp(&a.expected_value())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.id.cmp(&b.id))
        });
        open
    }

    /// Brier score over resolved hypotheses (0 = perfect, 1 = worst),
    /// plus the count scored. None until something resolves.
    pub fn brier_score(&self) -> Option<(f64, usize)> {
        let mut sum = 0.0;
        let mut n = 0usize;
        for h in self.hypotheses.values() {
            let (Some(p_bp), outcome) = (h.resolved_posterior_bp, h.status) else {
                continue;
            };
            let y = match outcome {
                HypothesisStatus::Confirmed => 1.0,
                HypothesisStatus::Refuted => 0.0,
                _ => continue,
            };
            let p = p_bp as f64 / 10_000.0;
            sum += (p - y) * (p - y);
            n += 1;
        }
        (n > 0).then(|| (sum / n as f64, n))
    }

    pub fn class_stats(&self, class: &str) -> Option<&ClassStats> {
        self.class_stats.get(&class.trim().to_ascii_lowercase())
    }

    // -- critique -------------------------------------------------------------

    pub fn record_critique(&mut self, critique: Critique) {
        self.critiques.insert(critique.finding_id.clone(), critique);
    }

    pub fn critique(&self, finding_id: &str) -> Option<&Critique> {
        self.critiques.get(finding_id)
    }

    // -- plan steps -----------------------------------------------------------

    pub fn add_step(
        &mut self,
        title: &str,
        depends_on: Vec<u64>,
        asset_key: Option<String>,
        hypothesis_id: Option<u64>,
    ) -> u64 {
        self.next_step += 1;
        let id = self.next_step;
        self.steps.insert(
            id,
            PlanStep {
                id,
                title: title.trim().to_string(),
                depends_on,
                asset_key,
                hypothesis_id,
                status: StepStatus::Pending,
                visits: 0,
                mean_reward_milli: 0,
            },
        );
        id
    }

    pub fn set_step_status(&mut self, id: u64, status: StepStatus) -> bool {
        match self.steps.get_mut(&id) {
            Some(step) => {
                step.status = status;
                true
            }
            None => false,
        }
    }

    /// Record a visit + observed reward (information gained). Updates
    /// the running mean used by exploration/exploitation ranking.
    pub fn record_step_reward(&mut self, id: u64, reward_milli: i64) -> bool {
        let Some(step) = self.steps.get_mut(&id) else {
            return false;
        };
        step.visits += 1;
        self.total_step_visits += 1;
        let n = step.visits as i64;
        step.mean_reward_milli += (reward_milli - step.mean_reward_milli) / n;
        true
    }

    fn deps_done(&self, step: &PlanStep) -> bool {
        step.depends_on.iter().all(|dep| {
            self.steps
                .get(dep)
                .map(|s| s.status == StepStatus::Done)
                .unwrap_or(false)
        })
    }

    /// UCB score: mean reward + exploration bonus that grows for
    /// unvisited directions. Exploration is never capped.
    fn ucb_score(&self, step: &PlanStep) -> f64 {
        let mean = step.mean_reward_milli as f64 / 1000.0;
        let bonus =
            ((self.total_step_visits as f64 + 1.0).ln() / (step.visits as f64 + 1.0)).sqrt();
        // Linked hypothesis expected value breaks ties toward impact.
        let ev = step
            .hypothesis_id
            .and_then(|id| self.hypotheses.get(&id))
            .map(|h| h.expected_value())
            .unwrap_or(0.0);
        mean + bonus + ev
    }

    /// Autonomous next-step selection inside authorized scope: pending
    /// steps whose dependencies are done and whose asset (if any) is in
    /// the caller-supplied in-scope set, ranked by UCB. Full ordered
    /// list; scope filtering is correctness, ranking never blocks.
    pub fn ranked_next_steps(
        &self,
        in_scope_assets: &std::collections::BTreeSet<String>,
    ) -> Vec<&PlanStep> {
        let mut ready: Vec<&PlanStep> = self
            .steps
            .values()
            .filter(|s| s.status == StepStatus::Pending && self.deps_done(s))
            .filter(|s| match &s.asset_key {
                None => true,
                Some(asset) => in_scope_assets.contains(asset),
            })
            .collect();
        ready.sort_by(|a, b| {
            self.ucb_score(b)
                .partial_cmp(&self.ucb_score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.id.cmp(&b.id))
        });
        ready
    }

    // -- reflection / lessons ---------------------------------------------------

    pub fn record_lesson(
        &mut self,
        cause: FailureCause,
        what_failed: &str,
        lesson: &str,
        applies_to: Vec<String>,
    ) -> u64 {
        self.next_lesson += 1;
        let id = self.next_lesson;
        self.lessons.push(Lesson {
            id,
            cause,
            what_failed: what_failed.to_string(),
            lesson: lesson.to_string(),
            applies_to: applies_to
                .iter()
                .map(|t| t.trim().to_ascii_lowercase())
                .collect(),
        });
        id
    }

    /// Lessons applying to any of `tags`, newest last. Retrieved before
    /// repeating a direction so failures compound into method.
    pub fn lessons_for(&self, tags: &[&str]) -> Vec<&Lesson> {
        let wanted: Vec<String> = tags.iter().map(|t| t.trim().to_ascii_lowercase()).collect();
        self.lessons
            .iter()
            .filter(|l| l.applies_to.iter().any(|t| wanted.contains(t)))
            .collect()
    }

    pub fn lesson_count(&self) -> usize {
        self.lessons.len()
    }

    // -- brief ------------------------------------------------------------------

    /// Planner brief rendered from state: top hypotheses with posterior
    /// and uncertainty, calibration, ready steps, lesson count.
    pub fn brief(&self) -> String {
        let ranked = self.ranked_hypotheses();
        let mut out = format!(
            "mindset: {} open hypothesis(es), {} lesson(s)",
            ranked.len(),
            self.lessons.len()
        );
        if let Some((brier, n)) = self.brier_score() {
            out.push_str(&format!("; brier {brier:.3} over {n} resolved"));
        }
        for h in ranked.iter().take(5) {
            out.push_str(&format!(
                "; [{}] {} p={}bp ±{}bp ev={:.2}",
                h.class,
                h.title,
                h.posterior_bp(),
                h.uncertainty_bp(),
                h.expected_value()
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::hunt_control::{
        BoundExchange, EvidenceBinding, evaluate_binding,
    };
    use std::collections::BTreeSet;

    #[test]
    fn evidence_moves_posterior_both_ways() {
        let mut m = HuntMindset::new();
        let id = m.add_hypothesis("IDOR on /api/orders/{id}", "idor", Some(2000), 80, 2);
        assert_eq!(m.hypothesis(id).unwrap().posterior_bp(), 2000);
        // Strong supporting evidence: +2 nats ≈ 7.4x odds.
        let p = m
            .record_evidence(id, 2000, "exchange-7", "other user order returned")
            .unwrap();
        assert!(p > 6000, "posterior {p}");
        // Strong refuting evidence brings it back down.
        let p = m
            .record_evidence(id, -3000, "exchange-9", "403 with ownership check")
            .unwrap();
        assert!(p < 2000, "posterior {p}");
        // Uncertainty shrinks as evidence accumulates.
        let h = m.hypothesis(id).unwrap();
        assert!(h.uncertainty_bp() < 10_000);
    }

    #[test]
    fn ranking_is_full_list_by_expected_value() {
        let mut m = HuntMindset::new();
        let low = m.add_hypothesis("low", "xss", Some(1000), 10, 5);
        let high = m.add_hypothesis("high", "idor", Some(8000), 90, 1);
        let mid = m.add_hypothesis("mid", "ssrf", Some(5000), 50, 2);
        let ranked: Vec<u64> = m.ranked_hypotheses().iter().map(|h| h.id).collect();
        assert_eq!(ranked, vec![high, mid, low]); // nothing capped away
    }

    #[test]
    fn learning_loop_sets_class_prior_and_brier_scores() {
        let mut m = HuntMindset::new();
        for i in 0..4 {
            let id = m.add_hypothesis(&format!("idor {i}"), "idor", Some(9000), 50, 1);
            m.resolve_hypothesis(
                id,
                if i < 3 {
                    HypothesisStatus::Confirmed
                } else {
                    HypothesisStatus::Refuted
                },
            );
        }
        let stats = m.class_stats("idor").unwrap();
        assert_eq!((stats.resolved, stats.confirmed), (4, 3));
        // Laplace: (3+1)/(4+2) = 6667bp for the next idor hypothesis.
        let next = m.add_hypothesis("idor next", "idor", None, 50, 1);
        assert_eq!(m.hypothesis(next).unwrap().prior_bp, 6667);
        let (brier, n) = m.brier_score().unwrap();
        assert_eq!(n, 4);
        assert!(brier > 0.0 && brier < 0.25, "brier {brier}");
        // Abstention does not pollute calibration or priors.
        let abstain = m.add_hypothesis("unknown", "idor", None, 50, 1);
        m.resolve_hypothesis(abstain, HypothesisStatus::Abstained);
        assert_eq!(m.class_stats("idor").unwrap().resolved, 4);
    }

    #[test]
    fn claim_requires_proof_and_critique() {
        let binding = EvidenceBinding {
            finding_id: "f1".into(),
            exchange: Some(BoundExchange {
                exchange_id: "ex-1".into(),
                method: "GET".into(),
                url: "https://api.example.com/orders/2".into(),
                status: 200,
                decoded_body: "victim@example.com order total".into(),
            }),
            quotes: vec!["victim@example.com".into()],
            control: None,
        };
        let verdict = evaluate_binding(&binding);
        assert!(verdict.is_verified());
        // Proof alone is not a claim: critique missing.
        assert!(matches!(
            claim_verdict(&verdict, None),
            ClaimVerdict::LeadOnly(_)
        ));
        let critique = Critique {
            finding_id: "f1".into(),
            alternatives: vec!["own-account data".into()],
            alternatives_ruled_out: vec!["session was attacker account B".into()],
            control_tested: true,
            scope_rechecked: true,
            impact_on_other_users_shown: true,
        };
        assert_eq!(
            claim_verdict(&verdict, Some(&critique)),
            ClaimVerdict::Verified
        );
    }

    #[test]
    fn next_steps_respect_deps_and_scope_ranked_by_ucb() {
        let mut m = HuntMindset::new();
        let recon = m.add_step("recon", vec![], Some("example.com".into()), None);
        let exploit = m.add_step("test idor", vec![recon], Some("example.com".into()), None);
        let _oos = m.add_step("oos host", vec![], Some("other.com".into()), None);
        let scope: BTreeSet<String> = ["example.com".to_string()].into_iter().collect();
        let ready: Vec<u64> = m.ranked_next_steps(&scope).iter().map(|s| s.id).collect();
        assert_eq!(ready, vec![recon]); // dep-blocked + out-of-scope excluded
        m.set_step_status(recon, StepStatus::Done);
        let ready: Vec<u64> = m.ranked_next_steps(&scope).iter().map(|s| s.id).collect();
        assert_eq!(ready, vec![exploit]);
        // Exploration bonus: an unvisited step outranks a visited
        // zero-reward step, so new directions keep getting tried.
        let fresh = m.add_step("fresh direction", vec![], Some("example.com".into()), None);
        m.record_step_reward(exploit, 0);
        m.set_step_status(exploit, StepStatus::Pending);
        let ready: Vec<u64> = m.ranked_next_steps(&scope).iter().map(|s| s.id).collect();
        assert_eq!(ready[0], fresh);
    }

    #[test]
    fn lessons_retrieved_by_tag() {
        let mut m = HuntMindset::new();
        m.record_lesson(
            FailureCause::WrongAssumption,
            "assumed numeric ids sequential",
            "check id format from own account first",
            vec!["idor".into()],
        );
        m.record_lesson(
            FailureCause::ToolOrTransport,
            "ffuf wordlist path wrong",
            "verify tool inputs exist before dispatch",
            vec!["fuzzing".into()],
        );
        assert_eq!(m.lessons_for(&["idor"]).len(), 1);
        assert_eq!(m.lessons_for(&["ssrf"]).len(), 0);
        assert!(m.brief().contains("2 lesson(s)"));
    }
}
