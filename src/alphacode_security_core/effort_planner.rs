//! Effort allocation by expected value, with an explicit model of *resetting*
//! controls.
//!
//! Two failures motivate this module, both from the same field session.
//!
//! **1. The cheapest-looking question is not the most valuable one.** A target
//! exposed a rate limiter, an unbounded MFA endpoint, a password reset flow and
//! a set of authenticated object reads. The limiter was tested first because it
//! was mechanically simple, and roughly a sixth of the whole budget went into
//! re-verifying a protection that already worked, while the second factor — the
//! one class where state accumulates and findings concentrate — was reached only
//! after the budget was nearly gone. Ordering by *cost* selects the questions
//! that teach you least.
//!
//! **2. A resetting control looks unbounded.** Per-endpoint budgets that refill
//! produce a sequence like `400,400,400,...,429,400,400` across batches. Read
//! naively that is "the limiter is inconsistent". Read correctly it is "the
//! limiter works and refills". The retrospective's mistake was re-running batches
//! to explain a single anomalous tail instead of recognising that a limiter which
//! *eventually* blocks has already answered the only question that matters.
//! [`Hysteresis`] encodes that: a control that blocks at all, at any point, is
//! working; the refill interval is bookkeeping, not a security property.
//!
//! Nothing here is target-specific. All inputs are caller-supplied numbers and
//! opaque labels.

use serde::{Deserialize, Serialize};

/// How much a surface matters if it is broken. Ordered so callers can compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactTier {
    /// Cosmetic or informational consequence only.
    Negligible,
    /// Disclosure or misuse with limited blast radius.
    Limited,
    /// Authority or data crossed for a single user/tenant.
    Serious,
    /// Funds, identity, or privileged control within one trust boundary.
    Severe,
    /// Funds or control at scale; chain-completing primitive.
    Critical,
}

impl ImpactTier {
    /// Base weight. Deliberately super-linear: the difference between "limited"
    /// and "severe" must dominate a cost difference, or cheap work wins by
    /// default — which is exactly the failure mode being corrected.
    pub fn base(self) -> f64 {
        match self {
            Self::Negligible => 1.0,
            Self::Limited => 3.0,
            Self::Serious => 8.0,
            Self::Severe => 20.0,
            Self::Critical => 45.0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Negligible => "negligible",
            Self::Limited => "limited",
            Self::Serious => "serious",
            Self::Severe => "severe",
            Self::Critical => "critical",
        }
    }
}

/// How much state the target must accumulate before the question is answerable.
///
/// This is the ordering signal the session lacked. A stateless probe can run in
/// any order; a question needing an onboarded, funded, MFA-enabled identity must
/// be *scheduled early* because its prerequisites have their own latency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateDepth {
    /// Answerable with a single unauthenticated request.
    Stateless,
    /// Needs one authenticated identity.
    Authenticated,
    /// Needs a second identity or an owned object to compare against.
    MultiActor,
    /// Needs an established lifecycle: verified, funded, aged, multi-step.
    Lifecycle,
}

impl StateDepth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stateless => "stateless",
            Self::Authenticated => "authenticated",
            Self::MultiActor => "multi_actor",
            Self::Lifecycle => "lifecycle",
        }
    }

    /// How strongly to front-load this depth.
    ///
    /// Deeper questions score *higher* for scheduling, not lower, because the
    /// setup they need is serial work that must start early. Treating depth as a
    /// cost penalty is what pushed the second-factor work to the end of the
    /// session.
    pub fn front_load_bonus(self) -> f64 {
        match self {
            Self::Stateless => 1.0,
            Self::Authenticated => 1.15,
            Self::MultiActor => 1.35,
            Self::Lifecycle => 1.6,
        }
    }
}

/// Probeability of a hypothesis: can one more experiment change the answer?
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleStrength {
    /// A single request yields a pass/fail the reviewer can read. Strongest.
    Direct,
    /// An effect must be inferred from a state read-back.
    StateReadback,
    /// Only distinguishable via timing, ordering or a side channel.
    SideChannel,
    /// No observation would distinguish the hypothesis from its rival. Such a
    /// hypothesis must be refused outright ([`EvidencedHypothesis::is_admissible`]).
    None,
}

impl OracleStrength {
    pub fn factor(self) -> f64 {
        match self {
            Self::Direct => 1.0,
            Self::StateReadback => 0.7,
            Self::SideChannel => 0.35,
            Self::None => 0.0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::StateReadback => "state_readback",
            Self::SideChannel => "side_channel",
            Self::None => "none",
        }
    }
}

/// A hypothesis as the planner sees it: what it would be worth, what it costs,
/// and whether it can currently be answered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvidencedHypothesis {
    /// Opaque identifier chosen by the caller.
    pub id: String,
    /// One line a reviewer can read. Never a raw tool invocation.
    pub statement: String,
    pub impact: ImpactTier,
    pub depth: StateDepth,
    pub oracle: OracleStrength,
    /// Share of remaining budget the *setup* consumes before the first probe.
    /// Expressed in the same unit as `probe_cost`; the caller keeps them honest.
    pub setup_cost: f64,
    /// Cost of one discriminating experiment.
    pub probe_cost: f64,
    /// Remaining attempt budget. Reaching zero parks the hypothesis.
    pub attempts_remaining: u32,
    /// Attempts already spent (including ones that returned `Invalid`).
    pub attempts_spent: u32,
    /// Set when the harness cannot measure the hypothesis. A blocked hypothesis
    /// is never silently dropped from the plan.
    pub blocker: Option<String>,
    /// Conditions that would reopen a parked hypothesis.
    pub reopen_condition: Option<String>,
    /// Whether a proven-negative on this class has already been recorded for the
    /// same surface. Prevents re-testing ruled-out ground.
    pub previously_ruled_out: bool,
    /// Wall-clock time box in seconds, when the caller set one (I-17
    /// residual). Attempt budgets alone cannot bound a hypothesis whose
    /// probes are slow: eight tool calls can be eight minutes. A
    /// hypothesis that exceeds its box is parked as *inconclusive* —
    /// never as a negative — because the box expiring says something
    /// about the clock, not about the surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u64>,
    /// RFC 3339 timestamp of the first probe against this hypothesis,
    /// set by [`EvidencedHypothesis::note_started`]. The box runs from
    /// here, not from construction: a hypothesis can sit queued for
    /// most of a run without spending any of its box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

impl EvidencedHypothesis {
    pub fn new(
        id: impl Into<String>,
        statement: impl Into<String>,
        impact: ImpactTier,
        depth: StateDepth,
        oracle: OracleStrength,
    ) -> Self {
        Self {
            id: id.into(),
            statement: statement.into(),
            impact,
            depth,
            oracle,
            setup_cost: 0.0,
            probe_cost: 1.0,
            attempts_remaining: 3,
            attempts_spent: 0,
            blocker: None,
            reopen_condition: None,
            previously_ruled_out: false,
            max_seconds: None,
            started_at: None,
        }
    }

    pub fn with_setup_cost(mut self, cost: f64) -> Self {
        self.setup_cost = cost.max(0.0);
        self
    }

    pub fn with_probe_cost(mut self, cost: f64) -> Self {
        self.probe_cost = cost.max(0.0);
        self
    }

    pub fn with_attempts(mut self, attempts: u32) -> Self {
        self.attempts_remaining = attempts;
        self
    }

    pub fn blocked_by(mut self, reason: impl Into<String>) -> Self {
        self.blocker = Some(reason.into());
        self
    }

    /// Give this hypothesis a wall-clock time box (see `max_seconds`).
    /// The brief's starting calibration is ~180s or ~8 tool calls,
    /// whichever the caller reaches first; the attempt budget remains
    /// the call-count half of that pair.
    pub fn with_time_budget(mut self, seconds: u64) -> Self {
        self.max_seconds = Some(seconds);
        self
    }

    /// Start the time box at the first actual probe. Idempotent: a
    /// resumed or re-queued hypothesis keeps its original start, so
    /// the box measures total probing time, not queue position.
    pub fn note_started(&mut self, now: chrono::DateTime<chrono::Utc>) {
        if self.started_at.is_none() {
            self.started_at = Some(now.to_rfc3339());
        }
    }

    /// Whether the time box has run out at `now`. False whenever the
    /// box was never set or never started, and false on an unparseable
    /// start timestamp — bookkeeping must fail open, because parking a
    /// live hypothesis on a formatting error would silently shrink
    /// coverage.
    pub fn time_budget_exhausted(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        let (Some(max_seconds), Some(started_at)) = (self.max_seconds, self.started_at.as_deref())
        else {
            return false;
        };
        let Ok(started) = chrono::DateTime::parse_from_rfc3339(started_at) else {
            return false;
        };
        let elapsed = now.signed_duration_since(started.with_timezone(&chrono::Utc));
        elapsed.num_seconds() >= 0 && (elapsed.num_seconds() as u64) >= max_seconds
    }

    /// The park reason when the time box is exhausted at `now`, worded
    /// as what it is: inconclusive. A hypothesis parked this way may
    /// be returned to only if budget remains (the caller extends the
    /// box or raises the run budget); the report carries this reason
    /// so the gap is visible rather than absorbed into "no issue".
    pub fn time_box_reason(&self, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
        if !self.time_budget_exhausted(now) {
            return None;
        }
        Some(format!(
            "time box exhausted ({}s box spent without a discriminating result; \
             inconclusive, not a negative — reopens only if budget remains)",
            self.max_seconds.unwrap_or(0)
        ))
    }

    /// A hypothesis with no discriminating observation cannot be tested, and
    /// scheduling it would burn budget to learn nothing. Refused, not deferred.
    pub fn is_admissible(&self) -> bool {
        self.oracle != OracleStrength::None && self.oracle.factor() > 0.0
    }

    /// Why this hypothesis is not actionable right now, if it is not.
    pub fn not_actionable_reason(&self) -> Option<&str> {
        if !self.is_admissible() {
            return Some("no discriminating observation exists");
        }
        if let Some(blocker) = self.blocker.as_deref() {
            return Some(blocker);
        }
        if self.attempts_remaining == 0 {
            return Some("attempt budget exhausted");
        }
        if self.previously_ruled_out {
            return Some("previously ruled out on this surface");
        }
        None
    }

    /// Freshness: hypotheses that have never been probed get a small nudge so a
    /// stuck one cannot monopolise the queue forever.
    fn freshness(&self) -> f64 {
        if self.attempts_spent == 0 {
            1.1
        } else {
            // Each spent attempt without a result is evidence the cell is
            // harder than estimated: decay, never below a floor, so a
            // repeatedly-tried hypothesis sinks instead of re-winning the
            // queue on every replan.
            (1.0 / (1.0 + 0.15 * f64::from(self.attempts_spent))).max(0.4)
        }
    }

    /// Expected value per unit of cost.
    ///
    /// `impact base × depth front-load × oracle factor × freshness`
    /// over `setup_cost + probe_cost`. A minimum denominator of 1.0 keeps a free
    /// probe from producing an unbounded score that starves everything else.
    pub fn priority(&self) -> f64 {
        if !self.is_admissible() {
            return 0.0;
        }
        if self.time_budget_exhausted(chrono::Utc::now()) {
            return 0.0;
        }
        let numerator = self.impact.base()
            * self.depth.front_load_bonus()
            * self.oracle.factor()
            * self.freshness();
        let denominator = (self.setup_cost + self.probe_cost).max(1.0);
        numerator / denominator
    }
}

/// How a control behaves across repeated observation. Separates "blocks" from
/// "blocks and then refills", so a refilling limiter cannot be mistaken for a
/// broken one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlBehaviour {
    /// Not yet observed blocking.
    #[default]
    Unproven,
    /// Blocked and has not permitted anything since the block.
    Blocking,
    /// Blocked, then permitted again after an interval. **Still working.**
    BlockingThenRefilling,
}

impl ControlBehaviour {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unproven => "unproven",
            Self::Blocking => "blocking",
            Self::BlockingThenRefilling => "blocking_then_refilling",
        }
    }

    /// The only question that matters: did the control ever do its job?
    ///
    /// If it did, chasing the refill interval is not security work. This is the
    /// predicate that ends the wasted batches.
    pub fn control_holds(self) -> bool {
        !matches!(self, Self::Unproven)
    }
}

/// Tracker for controls whose counters reset.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Hysteresis {
    behaviour: ControlBehaviour,
    /// First observed block. Existence alone settles the question.
    first_block_at: Option<String>,
    /// Attempt index of each observed block, for a human-readable summary.
    blocks: Vec<u32>,
    /// Highest reported remaining budget seen, used only for the summary line.
    peak_remaining: Option<i64>,
    /// True while the most recent observation was a block and no permit has been
    /// seen since. This is what distinguishes "still limited" from "refilled":
    /// without it, several consecutive blocks in one burst (429, 429, 429) were
    /// read as refilling, because a block followed a block.
    blocked_since_last_permit: bool,
}

impl Hysteresis {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn behaviour(&self) -> ControlBehaviour {
        self.behaviour
    }

    /// Feed one observation.
    ///
    /// `blocked` is whether the target refused *because of the control*;
    /// `remaining` is the server-reported budget when exposed.
    ///
    /// The behaviour only becomes [`ControlBehaviour::BlockingThenRefilling`] on
    /// a **permit that follows a block**. A block that follows a block is still
    /// the same limited state: calling it a refill would be wrong factually (no
    /// permit was observed) and wrong in the direction that matters, because it
    /// would imply a refill window that never happened. Several consecutive 429s
    /// in a single burst are the common case, and they are not a refill.
    pub fn observe(&mut self, attempt: u32, blocked: bool, remaining: Option<i64>) {
        if let Some(rem) = remaining {
            self.peak_remaining = Some(self.peak_remaining.map_or(rem, |p| p.max(rem)));
        }

        if blocked {
            if self.behaviour == ControlBehaviour::Unproven {
                self.first_block_at = Some(chrono::Utc::now().to_rfc3339());
            }
            // Every block is retained for the summary, but the state leaves
            // `Unproven` only once, and only a later permit can mark a refill.
            self.behaviour = ControlBehaviour::Blocking;
            self.blocks.push(attempt);
            self.blocked_since_last_permit = true;
            return;
        }

        // A permit. It proves a refill only if the control was blocking a moment
        // ago; a permit while still `Unproven` proves nothing about the control.
        if self.behaviour != ControlBehaviour::Unproven && self.blocked_since_last_permit {
            self.behaviour = ControlBehaviour::BlockingThenRefilling;
        }
        self.blocked_since_last_permit = false;
    }

    /// Should any further budget go into this control?
    ///
    /// Deliberately the inverse of "is it interesting". A refilling limiter is
    /// interesting to a capacity planner and irrelevant to a security review.
    pub fn worth_more_budget(&self) -> bool {
        !self.behaviour.control_holds()
    }

    pub fn summary(&self) -> String {
        match self.behaviour {
            ControlBehaviour::Unproven => "control not yet observed blocking".to_string(),
            ControlBehaviour::Blocking => {
                format!("control blocked at attempt(s) {:?}; holds", self.blocks)
            }
            ControlBehaviour::BlockingThenRefilling => format!(
                "control blocked at attempts {:?} then refilled (peak remaining {:?}); holds — \
                 refill interval is capacity, not a security property",
                self.blocks, self.peak_remaining
            ),
        }
    }
}

/// The ordered plan: highest expected value first, with everything retained.
///
/// A planner that *drops* a hypothesis has silently narrowed the objective.
/// This one only orders.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EffortPlan {
    /// Actionable hypotheses, best first.
    pub ordered: Vec<PlannedEffort>,
    /// Retained but not currently actionable, with the reason. Never dropped.
    pub inactive: Vec<InactiveEffort>,
    /// Sum of `setup_cost` for actionable entries — the serial work to start
    /// now so the deep questions become answerable.
    pub setup_backlog: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedEffort {
    pub id: String,
    pub statement: String,
    pub priority: f64,
    /// Human-readable arithmetic, so the ordering can be argued with.
    pub rationale: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InactiveEffort {
    pub id: String,
    pub statement: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_condition: Option<String>,
}

/// Rank hypotheses by expected value, then fit them to a time budget:
/// ranked items are admitted while cumulative setup+probe cost stays
/// within `budget_hours`; the remainder come back as `deferred` (still in
/// ranked order) so what the budget excluded is visible, not silently cut.
/// A non-positive or non-finite budget means "no budget": everything is
/// admitted and nothing is deferred.
pub fn plan_with_budget(
    hypotheses: impl IntoIterator<Item = EvidencedHypothesis>,
    budget_hours: f64,
) -> (EffortPlan, Vec<PlannedEffort>) {
    let items: Vec<EvidencedHypothesis> = hypotheses.into_iter().collect();
    let costs: std::collections::HashMap<String, f64> = items
        .iter()
        .map(|h| (h.id.clone(), (h.setup_cost + h.probe_cost).max(0.0)))
        .collect();
    let setup_costs: std::collections::HashMap<String, f64> = items
        .iter()
        .map(|h| (h.id.clone(), h.setup_cost.max(0.0)))
        .collect();
    let mut full = plan(items);
    if !budget_hours.is_finite() || budget_hours <= 0.0 {
        return (full, Vec::new());
    }
    let mut spent = 0.0;
    let mut admitted = Vec::new();
    let mut deferred = Vec::new();
    for item in full.ordered.drain(..) {
        let cost = costs.get(&item.id).copied().unwrap_or(0.0);
        if spent + cost <= budget_hours {
            spent += cost;
            admitted.push(item);
        } else {
            deferred.push(item);
        }
    }
    // The backlog must describe the admitted plan, not the unfiltered
    // one: it previously summed setup over *all* items, so a budgeted
    // plan overstated the setup it actually carried.
    full.setup_backlog = admitted
        .iter()
        .map(|item| setup_costs.get(&item.id).copied().unwrap_or(0.0))
        .sum();
    full.ordered = admitted;
    (full, deferred)
}

/// Rank hypotheses by expected value. Stable and deterministic.
pub fn plan(hypotheses: impl IntoIterator<Item = EvidencedHypothesis>) -> EffortPlan {
    let mut plan = EffortPlan::default();
    for h in hypotheses {
        let inactive_reason = h
            .not_actionable_reason()
            .map(str::to_string)
            .or_else(|| h.time_box_reason(chrono::Utc::now()));
        if let Some(reason) = inactive_reason {
            plan.inactive.push(InactiveEffort {
                id: h.id.clone(),
                statement: h.statement.clone(),
                reason,
                reopen_condition: h.reopen_condition.clone(),
            });
            continue;
        }
        let priority = h.priority();
        plan.setup_backlog += h.setup_cost;
        plan.ordered.push(PlannedEffort {
            id: h.id.clone(),
            statement: h.statement.clone(),
            priority,
            rationale: format!(
                "impact {}×{} depth {}×{} oracle {}×{} freshness {}÷ cost {:.1} = {:.2}",
                h.impact.as_str(),
                h.impact.base(),
                h.depth.as_str(),
                h.depth.front_load_bonus(),
                h.oracle.as_str(),
                h.oracle.factor(),
                h.freshness(),
                (h.setup_cost + h.probe_cost).max(1.0),
                priority,
            ),
        });
    }
    // Highest priority first; ties broken on id so replans are reproducible.
    plan.ordered.sort_by(|a, b| {
        b.priority
            .partial_cmp(&a.priority)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(id: &str, impact: ImpactTier, depth: StateDepth) -> EvidencedHypothesis {
        EvidencedHypothesis::new(
            id,
            format!("hypothesis {id}"),
            impact,
            depth,
            OracleStrength::Direct,
        )
    }

    #[test]
    fn time_box_parks_as_inconclusive_not_negative() {
        let start = chrono::Utc::now() - chrono::Duration::seconds(600);
        let mut hypothesis = h(
            "slow-oracle",
            ImpactTier::Serious,
            StateDepth::Authenticated,
        )
        .with_time_budget(180);
        hypothesis.note_started(start);
        // Ten minutes into a three-minute box: exhausted.
        assert!(hypothesis.time_budget_exhausted(chrono::Utc::now()));
        let reason = hypothesis
            .time_box_reason(chrono::Utc::now())
            .expect("exhausted box must give a park reason");
        assert!(
            reason.contains("inconclusive"),
            "reason must not read as a negative: {reason}"
        );
        // And the planner parks it as inactive instead of ordering it.
        let plan = plan([hypothesis]);
        assert!(plan.ordered.is_empty());
        assert_eq!(plan.inactive.len(), 1);
        assert!(plan.inactive[0].reason.contains("time box exhausted"));
    }

    #[test]
    fn time_box_only_runs_from_the_first_probe() {
        let mut hypothesis =
            h("queued", ImpactTier::Serious, StateDepth::Authenticated).with_time_budget(180);
        // Never started: no box is spent, however old the hypothesis is.
        assert!(!hypothesis.time_budget_exhausted(chrono::Utc::now()));
        assert!(hypothesis.time_box_reason(chrono::Utc::now()).is_none());
        hypothesis.note_started(chrono::Utc::now());
        assert!(!hypothesis.time_budget_exhausted(chrono::Utc::now()));
        // note_started is idempotent — a re-queue must not reset the box.
        let started = hypothesis.started_at.clone();
        hypothesis.note_started(chrono::Utc::now() + chrono::Duration::seconds(3600));
        assert_eq!(hypothesis.started_at, started);
        // No budget at all: never exhausted.
        let unboxed = h("unboxed", ImpactTier::Serious, StateDepth::Authenticated);
        assert!(!unboxed.time_budget_exhausted(chrono::Utc::now()));
    }

    #[test]
    fn deep_high_impact_outranks_cheap_shallow() {
        // The exact inversion from the session: a cheap stateless check must not
        // beat a serious lifecycle question just because it is easier.
        let cheap =
            h("rate-limit", ImpactTier::Negligible, StateDepth::Stateless).with_probe_cost(1.0);
        let valuable = h("mfa-replay", ImpactTier::Severe, StateDepth::Lifecycle)
            .with_setup_cost(2.0)
            .with_probe_cost(1.0);
        let plan = plan([cheap, valuable]);
        assert_eq!(plan.ordered[0].id, "mfa-replay");
        assert!(plan.ordered[0].priority > plan.ordered[1].priority);
    }

    #[test]
    fn cost_dominates_only_at_equal_value() {
        let expensive =
            h("a", ImpactTier::Serious, StateDepth::Authenticated).with_probe_cost(10.0);
        let cheap = h("b", ImpactTier::Serious, StateDepth::Authenticated).with_probe_cost(1.0);
        let plan = plan([expensive, cheap]);
        assert_eq!(plan.ordered[0].id, "b");
    }

    #[test]
    fn admissibility_bar_refuses_unfalsifiable_work() {
        let vague = EvidencedHypothesis::new(
            "vague",
            "something might be wrong here",
            ImpactTier::Critical,
            StateDepth::Stateless,
            OracleStrength::None,
        );
        assert!(!vague.is_admissible());
        assert_eq!(vague.priority(), 0.0);
        let plan = plan([vague]);
        assert!(plan.ordered.is_empty());
        assert_eq!(plan.inactive.len(), 1);
        assert_eq!(
            plan.inactive[0].reason,
            "no discriminating observation exists"
        );
    }

    #[test]
    fn blocked_hypotheses_are_retained_not_dropped() {
        let blocked = h(
            "needs-second-tenant",
            ImpactTier::Severe,
            StateDepth::MultiActor,
        )
        .blocked_by("second owned tenant required");
        let plan = plan([blocked]);
        assert!(plan.ordered.is_empty());
        assert_eq!(plan.inactive.len(), 1);
        assert!(plan.inactive[0].reason.contains("second owned tenant"));
    }

    #[test]
    fn ruled_out_ground_is_not_rescheduled() {
        let mut ruled = h("idor", ImpactTier::Serious, StateDepth::MultiActor);
        ruled.previously_ruled_out = true;
        let plan = plan([ruled]);
        assert!(plan.ordered.is_empty());
        assert_eq!(
            plan.inactive[0].reason,
            "previously ruled out on this surface"
        );
    }

    #[test]
    fn refilling_limiter_still_holds() {
        // The session's actual sequence: permitted attempts, a block, permits.
        let mut hyst = Hysteresis::new();
        for attempt in 1..=100 {
            hyst.observe(attempt, false, Some(100 - i64::from(attempt)));
        }
        assert_eq!(hyst.behaviour(), ControlBehaviour::Unproven);
        assert!(hyst.worth_more_budget());

        hyst.observe(101, true, Some(0));
        assert_eq!(hyst.behaviour(), ControlBehaviour::Blocking);
        assert!(
            !hyst.worth_more_budget(),
            "a proven block ends the question"
        );

        // Window refills; the limiter still worked.
        hyst.observe(102, false, Some(0));
        assert_eq!(hyst.behaviour(), ControlBehaviour::BlockingThenRefilling);
        assert!(
            !hyst.worth_more_budget(),
            "refill interval is capacity, not a bypass"
        );
        assert!(hyst.summary().contains("holds"));
    }

    #[test]
    fn consecutive_blocks_are_not_a_refill() {
        // Regression: a burst of consecutive 429s with no permit in between was
        // classified as BlockingThenRefilling, implying a refill window that was
        // never observed.
        let mut hyst = Hysteresis::new();
        hyst.observe(101, true, Some(0));
        assert_eq!(hyst.behaviour(), ControlBehaviour::Blocking);
        hyst.observe(102, true, Some(0));
        hyst.observe(103, true, Some(0));
        assert_eq!(
            hyst.behaviour(),
            ControlBehaviour::Blocking,
            "blocks after blocks must stay Blocking, not become a refill"
        );
        assert_eq!(hyst.blocks, vec![101, 102, 103]);
        assert!(!hyst.worth_more_budget());
    }

    #[test]
    fn permit_while_unproven_proves_nothing() {
        let mut hyst = Hysteresis::new();
        for attempt in 1..=5 {
            hyst.observe(attempt, false, Some(100 - i64::from(attempt)));
        }
        assert_eq!(hyst.behaviour(), ControlBehaviour::Unproven);
        assert!(hyst.worth_more_budget());
    }

    #[test]
    fn never_blocking_control_keeps_its_budget() {
        let mut hyst = Hysteresis::new();
        for attempt in 1..=50 {
            hyst.observe(attempt, false, None);
        }
        assert!(
            hyst.worth_more_budget(),
            "unproven control is still a question"
        );
    }

    #[test]
    fn plan_is_deterministic_on_ties() {
        let a = h("aaa", ImpactTier::Serious, StateDepth::Authenticated);
        let b = h("bbb", ImpactTier::Serious, StateDepth::Authenticated);
        let p1 = plan([a.clone(), b.clone()]);
        let p2 = plan([b, a]);
        let ids1: Vec<_> = p1.ordered.iter().map(|e| e.id.as_str()).collect();
        let ids2: Vec<_> = p2.ordered.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids1, ids2);
        assert_eq!(ids1, vec!["aaa", "bbb"]);
    }

    #[test]
    fn setup_backlog_is_reported_separately() {
        let deep = h("deep", ImpactTier::Severe, StateDepth::Lifecycle).with_setup_cost(4.0);
        let flat = h("flat", ImpactTier::Limited, StateDepth::Stateless);
        let p = plan([deep, flat]);
        assert!((p.setup_backlog - 4.0).abs() < f64::EPSILON);
    }

    #[test]
    fn impact_ordering_is_monotonic() {
        let tiers = [
            ImpactTier::Negligible,
            ImpactTier::Limited,
            ImpactTier::Serious,
            ImpactTier::Severe,
            ImpactTier::Critical,
        ];
        for pair in tiers.windows(2) {
            assert!(pair[1].base() > pair[0].base());
        }
    }
}
