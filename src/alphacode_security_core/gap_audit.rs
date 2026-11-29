//! Gap audit — derive "what we never tested" from the coverage matrix instead of
//! from recollection.
//!
//! In the motivating session, nine material gaps were discovered *while writing
//! the final report*: dangling DNS candidates that stayed unverified even though
//! the target's edge layer was returning origin-resolution errors on several
//! hosts; OAuth provider exchange flows that were never exercised end to end; a
//! whole class of object-level authorization that was untestable only because
//! no second identity had been provisioned; and a handful of others. Every one
//! was cheap to close and none was noticed until it was too late to close.
//!
//! That is not a budget problem, it is a bookkeeping problem. If the engagement
//! has a matrix of (surface × class) with an explicit state for every cell, the
//! empty cells *are* the gap list and they exist from minute one. This module
//! produces that list mechanically, ranks it by expected value using the same
//! arithmetic as [`super::effort_planner`], and refuses to let a cell be closed
//! by a measurement that was invalid.
//!
//! The audit is also honest about the difference between:
//! * a cell that was **tested** (an experiment ran and produced evidence),
//! * a cell that was **inspected** (code or config read, behaviour not exercised),
//! * a cell that is **invalid** (an attempt ran but the harness could not
//!   measure), and
//! * a cell that was **never reached**.
//!
//! Collapsing those four into "done" is how a report ends up claiming coverage
//! it does not have.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::control_ledger::{ControlLedger, ControlOutcome};
use super::effort_planner::{ImpactTier, OracleStrength, StateDepth};

/// The strongest evidence we hold about one (surface, class) cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellState {
    /// No attempt was made.
    Unreached,
    /// Read the code or configuration; did not exercise the behaviour. This is
    /// *not* coverage of the vulnerability class and must not be counted as such.
    Inspected,
    /// An attempt ran but the harness could not measure it (dead session, tool
    /// error, canary failure, lockout). Says nothing about the target.
    Invalid,
    /// The property was exercised and did not hold; a candidate exists.
    TestedFails,
    /// The property was exercised and held.
    TestedHolds,
}

impl CellState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreached => "unreached",
            Self::Inspected => "inspected",
            Self::Invalid => "invalid",
            Self::TestedHolds => "tested_holds",
            Self::TestedFails => "tested_fails",
        }
    }

    /// Does this cell count as coverage of the vulnerability class?
    ///
    /// Only a real exercise counts. `Inspected` is knowledge about the code, not
    /// about the running target; claiming otherwise is the failure this enum
    /// exists to prevent.
    pub fn counts_as_coverage(self) -> bool {
        matches!(self, Self::TestedHolds | Self::TestedFails)
    }

    /// Must this cell appear in the gap list?
    ///
    /// `Inspected` counts as a gap because reading a call site is not the same as
    /// proving the boundary holds at runtime.
    pub fn is_gap(self) -> bool {
        matches!(self, Self::Unreached | Self::Inspected | Self::Invalid)
    }

    /// Should closing this gap be prioritised over merely recording it?
    pub fn is_measurable_gap(self) -> bool {
        matches!(self, Self::Unreached | Self::Invalid)
    }
}

/// One cell in the audit matrix.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditCell {
    pub surface: String,
    pub class: String,
    pub state: CellState,
    /// What was done, in one line. Empty for `Unreached`.
    #[serde(default)]
    pub evidence: String,
    /// Impact if this class were broken on this surface.
    pub impact: ImpactTier,
    /// Prerequisites needed to close it.
    pub depth: StateDepth,
    /// How cleanly a single experiment answers it.
    pub oracle: OracleStrength,
    /// Why it could not be closed, when that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
}

impl AuditCell {
    pub fn new(
        surface: impl Into<String>,
        class: impl Into<String>,
        state: CellState,
        impact: ImpactTier,
        depth: StateDepth,
        oracle: OracleStrength,
    ) -> Self {
        Self {
            surface: surface.into(),
            class: class.into(),
            state,
            evidence: String::new(),
            impact,
            depth,
            oracle,
            blocker: None,
        }
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = evidence.into();
        self
    }

    pub fn blocked_by(mut self, reason: impl Into<String>) -> Self {
        self.blocker = Some(reason.into());
        self
    }

    fn key(&self) -> String {
        format!("{}\u{1f}{}", self.surface, self.class)
    }
}

/// A gap the report must disclose or the next pass must close.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gap {
    pub surface: String,
    pub class: String,
    pub state: CellState,
    /// Expected value of closing it, using the effort-planner arithmetic.
    pub priority: f64,
    /// Whether a single experiment is enough, or setup is required first.
    pub needs_setup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
    /// A sentence fit for the report's limitations section.
    pub disclosure: String,
}

/// The full matrix plus its derived gap list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GapAudit {
    cells: BTreeMap<String, AuditCell>,
    surfaces: BTreeSet<String>,
    classes: BTreeSet<String>,
}

/// A durable block result. Missing canaries fail closed on deserialization.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageRow {
    pub hypothesis_id: String,
    pub cell: AuditCell,
    #[serde(default)]
    pub canary_before: bool,
    #[serde(default)]
    pub canary_after: bool,
}

impl GapAudit {
    /// Apply a JSONL ledger atomically: malformed lines never partially update coverage.
    pub fn ingest_jsonl(&mut self, input: &str) -> Result<(), String> {
        let mut next = self.clone();
        for (index, line) in input.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut row: CoverageRow = serde_json::from_str(line)
                .map_err(|e| format!("coverage line {}: {e}", index + 1))?;
            if row.hypothesis_id.trim().is_empty() {
                return Err(format!(
                    "coverage line {}: hypothesis id required",
                    index + 1
                ));
            }
            if !row.canary_before || !row.canary_after {
                row.cell.state = CellState::Invalid;
                row.cell.blocker = Some("session canary failed or missing".into());
            }
            next.insert(row.cell);
        }
        *self = next;
        Ok(())
    }

    pub fn write_gaps(&self, path: &std::path::Path) -> std::io::Result<()> {
        super::research_session::write_private_atomic(path, self.to_markdown().as_bytes())
    }

    /// Seed known retrospective gaps at map time, before any probe runs.
    pub fn plan_surface(&mut self, surface: &str) {
        // Per-class impact and oracle strength. Seeding every cell with
        // `OracleStrength::None` made `gaps()` compute priority 0.0 for the
        // entire retrospective list, so the highest-value known gaps sorted
        // arbitrarily and were indistinguishable from noise.
        for (class, depth, impact, oracle) in [
            (
                "dangling_dns_takeover",
                StateDepth::Stateless,
                ImpactTier::Serious,
                OracleStrength::Direct,
            ),
            (
                "oauth_social_login",
                StateDepth::MultiActor,
                ImpactTier::Severe,
                OracleStrength::StateReadback,
            ),
            (
                "two_account_idor_a_to_b",
                StateDepth::MultiActor,
                ImpactTier::Severe,
                OracleStrength::Direct,
            ),
            (
                "two_account_idor_b_to_a",
                StateDepth::MultiActor,
                ImpactTier::Severe,
                OracleStrength::Direct,
            ),
            (
                "account_linking_email_collision",
                StateDepth::MultiActor,
                ImpactTier::Severe,
                OracleStrength::StateReadback,
            ),
            (
                "monetary_toctou",
                StateDepth::Lifecycle,
                ImpactTier::Critical,
                OracleStrength::StateReadback,
            ),
            (
                "internal_sso_hosts",
                StateDepth::Authenticated,
                ImpactTier::Serious,
                OracleStrength::Direct,
            ),
            (
                "secondary_host_routes",
                StateDepth::Stateless,
                ImpactTier::Limited,
                OracleStrength::Direct,
            ),
            (
                "encryption_fail_open",
                StateDepth::Lifecycle,
                ImpactTier::Severe,
                OracleStrength::StateReadback,
            ),
            (
                "mfa_session_revocation",
                StateDepth::Lifecycle,
                ImpactTier::Severe,
                OracleStrength::StateReadback,
            ),
            (
                "one_time_replay_ordering_window",
                StateDepth::Lifecycle,
                ImpactTier::Serious,
                OracleStrength::SideChannel,
            ),
        ] {
            if self.get(surface, class).is_none() {
                self.insert(AuditCell::new(
                    surface,
                    class,
                    CellState::Unreached,
                    impact,
                    depth,
                    oracle,
                ));
            }
        }
    }

    pub fn planned_cells(&self) -> Vec<AuditCell> {
        self.cells.values().cloned().collect()
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, cell: AuditCell) -> &mut Self {
        self.surfaces.insert(cell.surface.clone());
        self.classes.insert(cell.class.clone());
        let key = cell.key();
        // A later clean read cannot erase an observed security failure, and
        // a non-test (unreached / inspected / invalid) can never downgrade a
        // cell that was actually exercised, in either direction: an invalid
        // retry says nothing about the target, so it must not erase a
        // `TestedHolds` any more than a clean read erases a `TestedFails`.
        if self.cells.get(&key).is_some_and(|existing| {
            existing.state == CellState::TestedFails && cell.state != CellState::TestedFails
        }) {
            return self;
        }
        if self.cells.get(&key).is_some_and(|existing| {
            existing.state.counts_as_coverage() && !cell.state.counts_as_coverage()
        }) {
            return self;
        }
        // An Invalid cell's blocker ("session canary failed") is the
        // reason the cell could not be tested; a later non-test insert
        // must not silently drop it — the limitations paragraph exists
        // to surface exactly that text. A real test (coverage) or a
        // fresh Invalid verdict may still replace it.
        if self.cells.get(&key).is_some_and(|existing| {
            existing.state == CellState::Invalid
                && existing.blocker.is_some()
                && cell.state != CellState::Invalid
                && !cell.state.counts_as_coverage()
        }) {
            return self;
        }
        self.cells.insert(key, cell);
        self
    }

    /// Mark a cell from a control-ledger verdict, keeping both views consistent.
    ///
    /// This is the bridge that stops the two ledgers disagreeing: if the control
    /// ledger says the measurement was invalid, the audit cell cannot be
    /// `TestedHolds`.
    pub fn ingest_control(&mut self, ledger: &ControlLedger, mut cell: AuditCell) -> CellState {
        let (state, evidence) = match ledger.get(&cell.surface, &cell.class) {
            Some(record) => (
                match record.outcome {
                    ControlOutcome::ControlWorks => CellState::TestedHolds,
                    ControlOutcome::ControlBypassed | ControlOutcome::Finding => {
                        CellState::TestedFails
                    }
                    ControlOutcome::Invalid => CellState::Invalid,
                    ControlOutcome::Observation => CellState::Inspected,
                },
                record.reason.clone(),
            ),
            None => (CellState::Unreached, String::new()),
        };
        cell.state = state;
        cell.evidence = evidence;
        let surface = cell.surface.clone();
        let class = cell.class.clone();
        self.insert(cell);
        self.get(&surface, &class)
            .expect("inserted audit cell")
            .state
    }

    /// Emit every outstanding planned cell, without truncating the audit.
    pub fn to_markdown(&self) -> String {
        let gaps = self.gaps();
        let mut out = String::from("# Coverage gaps\n\n");
        for gap in &gaps {
            out.push_str(&format!("- {}\n", gap.disclosure));
        }
        if self.cells.is_empty() {
            out.push_str("No coverage matrix has been planned; coverage is unknown.\n");
        } else if gaps.is_empty() {
            out.push_str("All planned cells were exercised.\n");
        }
        out
    }

    pub fn get(&self, surface: &str, class: &str) -> Option<&AuditCell> {
        self.cells.get(&format!("{surface}\u{1f}{class}"))
    }

    /// Mutable access, so a verdict elsewhere can update the cell's state
    /// without replacing its impact/depth metadata.
    pub fn get_mut(&mut self, surface: &str, class: &str) -> Option<&mut AuditCell> {
        self.cells.get_mut(&format!("{surface}\u{1f}{class}"))
    }

    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    pub fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    pub fn class_count(&self) -> usize {
        self.classes.len()
    }

    /// Fraction of the matrix that was actually exercised.
    pub fn exercised_fraction(&self) -> f64 {
        if self.cells.is_empty() {
            return 0.0;
        }
        let tested = self
            .cells
            .values()
            .filter(|c| c.state.counts_as_coverage())
            .count();
        tested as f64 / self.cells.len() as f64
    }

    /// Every gap, highest expected value first.
    ///
    /// Ordering mirrors the effort planner so the closing order of gaps matches
    /// the ordering used everywhere else — and so a cheap shallow gap never
    /// outranks a severe deep one by accident.
    pub fn gaps(&self) -> Vec<Gap> {
        let mut gaps: Vec<Gap> = self
            .cells
            .values()
            .filter(|c| c.state.is_gap())
            .map(|c| {
                let needs_setup = matches!(c.depth, StateDepth::MultiActor | StateDepth::Lifecycle);
                // Expected value per unit cost, mirroring `effort_planner`:
                // without the denominator a deep lifecycle gap always beat a
                // cheap direct one regardless of price, and a known blocker
                // did not depress priority at all.
                let setup_cost = match c.depth {
                    StateDepth::Stateless => 1.0,
                    StateDepth::Authenticated => 2.0,
                    StateDepth::MultiActor => 3.0,
                    StateDepth::Lifecycle => 4.0,
                };
                let mut priority =
                    c.impact.base() * c.depth.front_load_bonus() * c.oracle.factor().max(0.0)
                        / setup_cost;
                if c.blocker.is_some() {
                    priority *= 0.5;
                }
                Gap {
                    surface: c.surface.clone(),
                    class: c.class.clone(),
                    state: c.state,
                    priority,
                    needs_setup,
                    blocker: c.blocker.clone(),
                    disclosure: disclosure_for(c),
                }
            })
            .collect();
        gaps.sort_by(|a, b| {
            b.priority
                .partial_cmp(&a.priority)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.surface.cmp(&b.surface))
                .then_with(|| a.class.cmp(&b.class))
        });
        gaps
    }

    /// Gaps that a single experiment can close without new fixtures.
    pub fn quick_wins(&self) -> Vec<Gap> {
        // A cell with no oracle is not closable by a single experiment —
        // no observation would distinguish the hypothesis from its
        // rival — so it is not a quick win even when nothing blocks it.
        let no_oracle: std::collections::HashSet<(&str, &str)> = self
            .cells
            .values()
            .filter(|c| c.oracle == super::effort_planner::OracleStrength::None)
            .map(|c| (c.surface.as_str(), c.class.as_str()))
            .collect();
        self.gaps()
            .into_iter()
            .filter(|g| {
                !g.needs_setup
                    && g.blocker.is_none()
                    && g.state.is_measurable_gap()
                    && !no_oracle.contains(&(g.surface.as_str(), g.class.as_str()))
            })
            .collect()
    }

    /// Gaps that need provisioning first. These are the ones that must be
    /// started early, not discovered late.
    pub fn setup_gaps(&self) -> Vec<Gap> {
        self.gaps()
            .into_iter()
            .filter(|g| g.needs_setup || g.blocker.is_some())
            .collect()
    }

    /// The limitations paragraph for a report: every material gap, stated
    /// plainly. A report that claims full coverage while this is non-empty is
    /// inaccurate, so this is what a caller should print rather than inventing
    /// prose.
    pub fn limitations_paragraph(&self) -> String {
        let gaps = self.gaps();
        if self.cells.is_empty() {
            return "No coverage matrix has been planned; coverage is unknown.".to_string();
        }
        if gaps.is_empty() {
            return "All planned (surface × vulnerability-class) cells were exercised.".to_string();
        }
        let mut out = String::new();
        out.push_str(&format!(
            "Coverage was partial: {} of {} planned cells were exercised ({:.0}%). \
             The following were not established and are not claimed:\n",
            self.cells
                .values()
                .filter(|c| c.state.counts_as_coverage())
                .count(),
            self.cells.len(),
            self.exercised_fraction() * 100.0
        ));
        for g in gaps.iter().take(20) {
            out.push_str(&format!("- {}\n", g.disclosure));
        }
        if gaps.len() > 20 {
            out.push_str(&format!(
                "- …and {} further unexercised cells.\n",
                gaps.len() - 20
            ));
        }
        out
    }

    /// Cross-check the audit against a control ledger and report contradictions.
    ///
    /// Two disagreements trap real mistakes:
    /// * The ledger recorded `Invalid` but the audit says `TestedHolds` — the
    ///   audit absorbed a broken measurement as a clean result.
    /// * The ledger recorded a candidate but the audit says `TestedHolds` — a
    ///   finding exists that the matrix thinks was negative.
    pub fn contradictions(&self, ledger: &ControlLedger) -> Vec<String> {
        let mut out = Vec::new();
        for cell in self.cells.values() {
            let Some(record) = ledger.get(&cell.surface, &cell.class) else {
                continue;
            };
            match (record.outcome, cell.state) {
                (ControlOutcome::Invalid, CellState::TestedHolds)
                | (ControlOutcome::Invalid, CellState::TestedFails) => out.push(format!(
                    "{}/{}: ledger says invalid ({}), audit claims {}",
                    cell.surface,
                    cell.class,
                    record.reason,
                    cell.state.as_str()
                )),
                (ControlOutcome::ControlBypassed, CellState::TestedHolds)
                | (ControlOutcome::Finding, CellState::TestedHolds) => out.push(format!(
                    "{}/{}: ledger holds a candidate ({}), audit says it held",
                    cell.surface, cell.class, record.reason
                )),
                _ => {}
            }
        }
        out
    }
}

fn disclosure_for(cell: &AuditCell) -> String {
    let why = match cell.state {
        CellState::Unreached => "was never exercised".to_string(),
        CellState::Inspected => {
            "was reviewed in source only; runtime behaviour was not exercised".to_string()
        }
        CellState::Invalid => {
            let mut s = "was attempted but the measurement was invalid".to_string();
            if let Some(blocker) = cell.blocker.as_deref() {
                s.push_str(&format!(" ({blocker})"));
            }
            s
        }
        CellState::TestedHolds | CellState::TestedFails => "was exercised".to_string(),
    };
    format!("`{}` on `{}` {}", cell.class, cell.surface, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(surface: &str, class: &str, state: CellState) -> AuditCell {
        AuditCell::new(
            surface,
            class,
            state,
            ImpactTier::Serious,
            StateDepth::Authenticated,
            OracleStrength::Direct,
        )
    }

    #[test]
    fn jsonl_missing_canary_is_invalid_and_bad_lines_are_atomic() {
        let mut audit = GapAudit::new();
        let row = CoverageRow {
            hypothesis_id: "h".into(),
            cell: cell("s", "c", CellState::TestedHolds),
            canary_before: true,
            canary_after: false,
        };
        let json = serde_json::to_string(&row).unwrap();
        audit.ingest_jsonl(&json).unwrap();
        assert_eq!(audit.get("s", "c").unwrap().state, CellState::Invalid);
        let mut empty = GapAudit::new();
        assert!(empty.ingest_jsonl(&format!("{json}\ninvalid")).is_err());
        assert_eq!(empty.cell_count(), 0);
    }

    #[test]
    fn ledger_ingestion_updates_coverage_without_promoting_observations() {
        let mut audit = GapAudit::new();
        let mut ledger = ControlLedger::new();
        ledger.classify("s", "c", ControlOutcome::Observation, "header present");
        assert_eq!(
            audit.ingest_control(&ledger, cell("s", "c", CellState::Unreached)),
            CellState::Inspected
        );
        ledger.classify("s", "c", ControlOutcome::Finding, "effect demonstrated");
        assert_eq!(
            audit.ingest_control(&ledger, cell("s", "c", CellState::Unreached)),
            CellState::TestedFails
        );
        ledger.classify("s", "c", ControlOutcome::Invalid, "session expired");
        assert_eq!(ledger.candidates().len(), 1);
        assert!(
            !GapAudit::new()
                .limitations_paragraph()
                .contains("All planned")
        );
    }

    #[test]
    fn inspected_is_not_coverage() {
        assert!(!CellState::Inspected.counts_as_coverage());
        assert!(CellState::Inspected.is_gap());
        assert!(!CellState::Inspected.is_measurable_gap());
    }

    #[test]
    fn invalid_is_a_gap_not_a_negative() {
        assert!(!CellState::Invalid.counts_as_coverage());
        assert!(CellState::Invalid.is_gap());
        // Invalid needs a *re-measurement*, so it is a measurable gap.
        assert!(CellState::Invalid.is_measurable_gap());
    }

    #[test]
    fn empty_cells_exist_from_the_start() {
        // Building the matrix immediately surfaces the gap list; nothing has to
        // be "remembered" at the end.
        let mut audit = GapAudit::new();
        audit.insert(cell("api.example", "mfa_bypass", CellState::Unreached));
        audit.insert(cell("api.example", "idor", CellState::Unreached));
        assert_eq!(audit.gaps().len(), 2);
        assert_eq!(audit.exercised_fraction(), 0.0);
    }

    #[test]
    fn exercised_fraction_counts_only_real_tests() {
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "a", CellState::TestedHolds));
        audit.insert(cell("s", "b", CellState::TestedFails));
        audit.insert(cell("s", "c", CellState::Inspected));
        audit.insert(cell("s", "d", CellState::Invalid));
        assert!((audit.exercised_fraction() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn gap_order_is_expected_value_not_alphabetical() {
        let mut audit = GapAudit::new();
        audit.insert(AuditCell::new(
            "a-cheap",
            "z",
            CellState::Unreached,
            ImpactTier::Negligible,
            StateDepth::Stateless,
            OracleStrength::Direct,
        ));
        audit.insert(AuditCell::new(
            "b-valuable",
            "a",
            CellState::Unreached,
            ImpactTier::Severe,
            StateDepth::Lifecycle,
            OracleStrength::Direct,
        ));
        let gaps = audit.gaps();
        assert_eq!(gaps[0].surface, "b-valuable");
    }

    #[test]
    fn quick_wins_exclude_those_needing_setup() {
        let mut audit = GapAudit::new();
        audit.insert(AuditCell::new(
            "s",
            "quick",
            CellState::Unreached,
            ImpactTier::Limited,
            StateDepth::Stateless,
            OracleStrength::Direct,
        ));
        audit.insert(AuditCell::new(
            "s",
            "needs-tenant",
            CellState::Unreached,
            ImpactTier::Severe,
            StateDepth::MultiActor,
            OracleStrength::Direct,
        ));
        let quick = audit.quick_wins();
        assert_eq!(quick.len(), 1);
        assert_eq!(quick[0].class, "quick");
        let setup = audit.setup_gaps();
        assert_eq!(setup.len(), 1);
        assert!(setup[0].needs_setup);
    }

    #[test]
    fn limitations_paragraph_states_the_fraction() {
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "a", CellState::TestedHolds));
        audit.insert(cell("s", "b", CellState::Unreached));
        let text = audit.limitations_paragraph();
        assert!(text.contains("1 of 2"));
        assert!(text.contains("50%"));
        assert!(text.contains("not claimed"));
        assert!(text.contains("`b` on `s`"));
    }

    #[test]
    fn contradictions_catch_absorbed_invalid() {
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "mfa", CellState::TestedHolds));
        let mut ledger = ControlLedger::new();
        ledger.classify("s", "mfa", ControlOutcome::Invalid, "token revoked");
        let problems = audit.contradictions(&ledger);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("invalid"));
    }

    #[test]
    fn contradictions_catch_lost_finding() {
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "otp", CellState::TestedHolds));
        let mut ledger = ControlLedger::new();
        ledger.classify("s", "otp", ControlOutcome::Finding, "replay accepted");
        assert_eq!(audit.contradictions(&ledger).len(), 1);
    }

    #[test]
    fn failures_outrank_later_clean_reads() {
        // A demonstrated failure must survive a later "holds" reading.
        assert!(CellState::TestedFails < CellState::TestedHolds);
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "otp", CellState::TestedFails));
        audit.insert(cell("s", "otp", CellState::TestedHolds));
        assert_eq!(audit.get("s", "otp").unwrap().state, CellState::TestedFails);
    }
}
