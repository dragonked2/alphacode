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
    /// Reviewed in source and settled there: the code path itself decides the
    /// outcome, so no live exercise is needed to account for the class.
    ///
    /// This exists because a source-only assessment otherwise cannot record a
    /// conclusion. `TestedHolds` means "exercised at runtime", which a source
    /// review did not do; `Inspected` is explicitly *not* coverage; and
    /// `Unreached` is wrong once the class was genuinely examined. Without a
    /// fourth option the only way to account for a source review was to
    /// overstate it. It counts as covered for the class on that asset, and its
    /// disclosure carries the limitation (`Inspected`'s "not exercised at
    /// runtime" wording) so the gap list never implies live proof it lacks.
    SourceOnly,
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
            Self::SourceOnly => "source_only",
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
        // `SourceOnly` is coverage *of the reviewed code path*, recorded with
        // the explicit limitation that runtime behaviour was not exercised.
        // Excluding it would make a completed source review indistinguishable
        // from one that never happened.
        matches!(
            self,
            Self::TestedHolds | Self::TestedFails | Self::SourceOnly
        )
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
    /// Typed prerequisite that must be in hand before this cell can be
    /// exercised. Derived from class + depth (see
    /// [`prerequisite_for`]); a missing prerequisite parks only this
    /// cell, never the whole hunt.
    #[serde(default)]
    pub prerequisite: Prerequisite,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
    /// A sentence fit for the report's limitations section.
    pub disclosure: String,
}

/// What must be in hand before a coverage cell can be exercised.
///
/// This is the typed model the hunt previously lacked: cells carried
/// only depth + free-text blocker, so "actionable" was never computed
/// and a missing test account read as a global blocker. With this,
/// availability is a predicate and a missing prerequisite parks only
/// the cells that actually need it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Prerequisite {
    /// Exercisable anonymously / statelessly right now.
    #[default]
    None,
    /// Needs one owned account/session.
    OneAccount,
    /// Needs two owned identities (cross-actor differential).
    TwoAccounts,
    /// Needs a lifecycle fixture (deliverable code channel, TOTP seed,
    /// payment instrument, tenant provisioning, ...).
    LifecycleFixture,
    /// Needs a reachable out-of-band listener.
    OobListener,
    /// Needs an installed scope policy covering the surface.
    ScopeGrant,
    /// Needs a tool repaired/installed before the test can run.
    ToolRepair,
    /// Genuinely needs an operator decision (submission, widening,
    /// secrets only the operator can supply).
    OperatorDecision,
}

impl Prerequisite {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OneAccount => "one_account",
            Self::TwoAccounts => "two_accounts",
            Self::LifecycleFixture => "lifecycle_fixture",
            Self::OobListener => "oob_listener",
            Self::ScopeGrant => "scope_grant",
            Self::ToolRepair => "tool_repair",
            Self::OperatorDecision => "operator_decision",
        }
    }

    /// Account-shaped prerequisites park as "auth" for rotation logic;
    /// everything else parks as "other".
    pub fn is_account_shaped(self) -> bool {
        matches!(
            self,
            Self::OneAccount | Self::TwoAccounts | Self::LifecycleFixture
        )
    }
}

/// What the hunt actually has in hand right now. Built by the runtime
/// from guard/identity state, the installed policy, and the OOB
/// listener; consumed by the actionable predicate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixtureAvailability {
    /// Owned accounts/sessions provisioned (distinct identities).
    pub accounts: usize,
    /// A lifecycle fixture (deliverable channel / seed) is in hand.
    pub lifecycle_fixture: bool,
    /// The OOB listener is up and reachable.
    pub oob_up: bool,
    /// A scope policy is installed for the session.
    pub scope_installed: bool,
}

impl FixtureAvailability {
    pub fn satisfies(&self, prerequisite: Prerequisite) -> bool {
        match prerequisite {
            Prerequisite::None => true,
            Prerequisite::OneAccount => self.accounts >= 1,
            Prerequisite::TwoAccounts => self.accounts >= 2,
            Prerequisite::LifecycleFixture => self.lifecycle_fixture || self.accounts >= 1,
            Prerequisite::OobListener => self.oob_up,
            Prerequisite::ScopeGrant => self.scope_installed,
            // Tool repair and operator decisions are never satisfied by
            // fixtures in hand; those cells stay parked until the
            // repair/decision actually happens.
            Prerequisite::ToolRepair | Prerequisite::OperatorDecision => false,
        }
    }
}

/// Classes whose anonymous surface is directly probeable even though
/// their full form is lifecycle/auth work: password-reset and OTP
/// request flows, OAuth authorize endpoints, MFA enrolment/challenge
/// surfaces, session cookie issuance, and default-credential checks
/// all answer an unauthenticated probe. Classifying them
/// setup-blocked excluded exactly the breadth a zero-account hunt can
/// run first.
const ANON_PROBEABLE_CLASSES: &[&str] = &[
    "password-reset",
    "account-recovery",
    "otp",
    "oauth",
    "oauth-device-code",
    "oidc-idtoken-confusion",
    "mfa",
    "mfa-bypass",
    "passkeys",
    "saml-sso",
    "sso-account-linking",
    "session",
    "authentication_bypass",
    "authentication-bypass",
    "default-credentials",
    "anti-automation",
    // AI-surface classes whose anonymous surface answers directly
    // (incident-pattern coverage; see ai_surface.rs). The
    // help-desk entry is non-deceptive flow probing of owned test
    // accounts only — classification grants no impersonation.
    "exposed-llm-endpoint",
    "mcp-server-trust",
    "model-dataset-supply-chain",
    "cicd-workflow-injection",
    "credential-exposure",
    "helpdesk-recovery-resistance",
    "llm-quota-abuse",
];

/// Classes that also get an explicit anonymous variant cell
/// (`<class>:anon`): the unauthenticated differential (can a
/// non-entitled/anonymous actor reach the object or input sink?) is a
/// real, closable experiment that needs no account, while the full
/// authenticated form parks until fixtures exist.
pub const ANON_VARIANT_CLASSES: &[&str] = &[
    "idor",
    "idor-write",
    "authorization",
    "sqli",
    "sql-injection",
    "ssrf",
    "xxe",
    "ssti",
    "template-injection",
    "path-traversal",
    "lfi",
    "file-upload",
    "graphql",
    "graphql-introspection",
    "jwt",
    "nosql",
    "nosql-injection",
    "command-injection",
    "rce",
    "mass-assignment",
    "business-logic",
    // AI-feature differentials: can an anonymous/non-entitled actor
    // reach the feature, corpus, session, or tool surface?
    "ai-feature-authorization",
    "rag-data-leakage",
    "agent-session-hijack",
    "mcp-server-trust",
    "llm-prompt-injection",
    "mcp-tool-poisoning",
];

/// The prerequisite for one cell, from its class and depth.
///
/// Anon variants and anon-probeable classes need nothing. Stateless
/// cells need nothing. Authenticated input classes need one account
/// for their full form (their `:anon` sibling covers the zero-account
/// breadth). Multi-actor differentials need two identities. Lifecycle
/// cells need a fixture. Unknown classes default to Authenticated
/// depth in the profile table, so they park behind one account
/// instead of being offered as no-setup quick wins that manufacture
/// credential-wall blocks.
pub fn prerequisite_for(class: &str, depth: StateDepth) -> Prerequisite {
    if class.ends_with(":anon") || ANON_PROBEABLE_CLASSES.contains(&class) {
        return Prerequisite::None;
    }
    match depth {
        StateDepth::Stateless => Prerequisite::None,
        StateDepth::Authenticated => Prerequisite::OneAccount,
        StateDepth::MultiActor => Prerequisite::TwoAccounts,
        StateDepth::Lifecycle => Prerequisite::LifecycleFixture,
    }
}

/// One ranked gap cell, borrowed: priority computed, nothing cloned
/// and no disclosure formatted. The full matrix is surfaces × ~127
/// classes, so materializing an owned [`Gap`] (three string clones
/// plus a disclosure sentence) for every cell just to count them or
/// keep the top few was the dominant cost of every summary/status
/// call. Count/top-n consumers work on these refs and only the
/// cells they actually surface become owned gaps.
struct RankedGap<'a> {
    cell: &'a AuditCell,
    priority: f64,
    needs_setup: bool,
}

/// Every summary-facing view of the gap list, from one ranked pass:
/// total, setup count, the top quick wins, and the capped markdown.
/// `summary()` used to recompute the whole matrix four times (posture
/// count, markdown, strategy quick wins, setup count); this is the
/// single pass those consumers now share.
pub struct GapViews {
    pub total: usize,
    pub setup_count: usize,
    pub quick_wins: Vec<Gap>,
    pub markdown: String,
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

    /// Seed the shipped vulnerability-class universe onto a surface.
    ///
    /// `plan_surface` seeds eleven hardcoded retrospective cells. That list is
    /// the *observed* gaps from one past engagement, not the class universe: a
    /// hunt seeded from it alone presents a matrix of eleven classes and calls
    /// the rest "not planned", so classes like `graphql`, `request-smuggling`,
    /// `cache-poisoning`, `race-condition`, `passkeys` and
    /// `sensitive-data-exposure` never appear in the gap list, the coverage
    /// dashboard, or the stop decision — the hunt ends with them silently
    /// untried, which is exactly the failure the audit module exists to
    /// prevent.
    ///
    /// This seeds every class from the shipped checklist
    /// (`coverage_checklist.json`, the same universe the orchestrator and the
    /// report already reference) as `Unreached`, so every class is a named
    /// cell from minute one: the empty cells *are* the gap list, and a hunt
    /// cannot close a surface while a class was never reached. Cells already
    /// present are preserved (see `insert_cell`), so this augments rather than
    /// overwrites real measurements.
    pub fn plan_surface_classes(&mut self, surface: &str) {
        // Seed with the shipped class list when it is loadable. On a parse
        // failure the loader returns a single named sentinel class, which is
        // still honest: it reports the checklist as unexamined rather than
        // implying coverage.
        //
        // Existing classes for this surface come from one range scan
        // over its key prefix (`surface\u{1f}class`): probing each of
        // the 127 classes with `get` formatted 127 lookup keys (and
        // BTree-searched each) on every re-plan of an already-planned
        // surface, which planning callers do per lead/next call.
        let existing: std::collections::HashSet<&str> = self
            .cells
            .range(format!("{surface}\u{1f}")..format!("{surface}\u{20}"))
            .map(|(_, cell)| cell.class.as_str())
            .collect();
        let missing: Vec<&str> = super::coverage_checklist::checklist_classes()
            .iter()
            .map(|class| class.slug.as_str())
            .filter(|slug| !existing.contains(slug))
            .collect();
        for slug in missing {
            let (impact, depth, oracle) = class_cell_profile(slug);
            self.insert(AuditCell::new(
                surface,
                slug,
                CellState::Unreached,
                impact,
                depth,
                oracle,
            ));
            // Anonymous variant: the zero-account differential for
            // auth-shaped classes. Without it, a hunt with no test
            // accounts sees only parked cells for these classes and
            // reads itself as blocked; with it, breadth continues and
            // only the authenticated form parks.
            if ANON_VARIANT_CLASSES.contains(&slug) {
                let anon = format!("{slug}:anon");
                if self.get(surface, &anon).is_none() {
                    self.insert(AuditCell::new(
                        surface,
                        anon,
                        CellState::Unreached,
                        impact,
                        StateDepth::Stateless,
                        oracle,
                    ));
                }
            }
        }
    }

    /// Seed every caveat surface with the full class universe.
    ///
    /// Convenience wrapper over [`Self::plan_surface_classes`] for callers that
    /// know the set of in-scope surfaces (the target host plus every discovered
    /// asset).
    pub fn plan_surfaces_classes<I, S>(&mut self, surfaces: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for surface in surfaces {
            self.plan_surface_classes(surface.as_ref());
        }
    }

    pub fn planned_cells(&self) -> Vec<AuditCell> {
        self.cells.values().cloned().collect()
    }

    /// Borrowed view of every cell, for read-only consumers that
    /// used to clone the whole matrix (surfaces × 127 cells, four
    /// strings each) just to read class/state/blocker.
    pub fn cells(&self) -> impl Iterator<Item = &AuditCell> {
        self.cells.values()
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, cell: AuditCell) -> &mut Self {
        self.insert_cell(cell);
        self
    }

    fn insert_cell(&mut self, cell: AuditCell) -> &AuditCell {
        // Clone into the index sets only when actually new: seeding
        // 127 cells for one surface cloned the surface string 127
        // times (and every class on every re-plan).
        if !self.surfaces.contains(&cell.surface) {
            self.surfaces.insert(cell.surface.clone());
        }
        if !self.classes.contains(&cell.class) {
            self.classes.insert(cell.class.clone());
        }
        match self.cells.entry(cell.key()) {
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(cell),
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let existing = entry.get();
                // Preserve demonstrated failures, exercised coverage, and the
                // reason a measurement was invalid against weaker updates.
                let preserve = (existing.state == CellState::TestedFails
                    && cell.state != CellState::TestedFails)
                    || (existing.state.counts_as_coverage() && !cell.state.counts_as_coverage())
                    || (existing.state == CellState::Invalid
                        && existing.blocker.is_some()
                        && cell.state != CellState::Invalid
                        && !cell.state.counts_as_coverage());
                if !preserve {
                    *entry.get_mut() = cell;
                }
                entry.into_mut()
            }
        }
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
        self.insert_cell(cell).state
    }

    /// Emit every outstanding planned cell, without truncating the audit.
    pub fn to_markdown(&self) -> String {
        self.markdown_from_ranked(&self.ranked_gaps())
    }

    /// [`Self::to_markdown`] over an already-ranked pass, so summary
    /// consumers share one ranking. Disclosures are formatted only
    /// for the twenty rows actually printed.
    fn markdown_from_ranked(&self, gaps: &[RankedGap<'_>]) -> String {
        let mut out = String::from("# Coverage gaps\n\n");
        // Capped: the full matrix dump (surfaces x 127 classes) rode
        // every status/export call, spending hunt context re-reading
        // unacted gaps. Top rows by priority plus class counts carry
        // the same decision; the matrix itself stays in state.
        let mut emitted_keys: std::collections::BTreeSet<(String, String)> =
            std::collections::BTreeSet::new();
        for gap in gaps.iter().take(20) {
            out.push_str(&format!("- {}\n", disclosure_for(gap.cell)));
            emitted_keys.insert((gap.cell.surface.clone(), gap.cell.class.clone()));
        }
        for gap in gaps.iter().skip(20) {
            if gap.cell.state == CellState::Invalid {
                let key = (gap.cell.surface.clone(), gap.cell.class.clone());
                if emitted_keys.insert(key) {
                    out.push_str(&format!("- {}\n", disclosure_for(gap.cell)));
                }
            }
        }
        let omitted = gaps
            .iter()
            .filter(|gap| {
                !emitted_keys.contains(&(gap.cell.surface.clone(), gap.cell.class.clone()))
            })
            .count();
        if omitted > 0 {
            let mut by_class: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for gap in gaps {
                if emitted_keys.contains(&(gap.cell.surface.clone(), gap.cell.class.clone())) {
                    continue;
                }
                *by_class.entry(gap.cell.class.as_str()).or_default() += 1;
            }
            let mut counts: Vec<_> = by_class.into_iter().collect();
            counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            out.push_str(&format!(
                "- …and {} more gaps ({} total). By class: {}\n",
                omitted,
                gaps.len(),
                counts
                    .iter()
                    .take(12)
                    .map(|(class, count)| format!("{class}×{count}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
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

    /// Cells planned for one surface. Lets matrix planning skip a
    /// surface that already carries the full class universe instead
    /// of re-probing every class key on every call.
    pub fn surface_cell_count(&self, surface: &str) -> usize {
        // Range over the surface's key prefix instead of scanning
        // every surface's cells.
        self.cells
            .range(format!("{surface}\u{1f}")..format!("{surface}\u{20}"))
            .count()
    }

    /// Cells per surface, one pass over the matrix (planning checks
    /// every recorded surface; per-surface scans would be
    /// surfaces × cells).
    pub fn surface_cell_counts(&self) -> BTreeMap<String, usize> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for cell in self.cells.values() {
            *counts.entry(cell.surface.as_str()).or_default() += 1;
        }
        counts
            .into_iter()
            .map(|(surface, count)| (surface.to_string(), count))
            .collect()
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

    /// Expected value of closing one cell, and whether it needs
    /// setup first. Mirrors `effort_planner`: without the cost
    /// denominator a deep lifecycle gap always beat a cheap direct
    /// one regardless of price, and a known blocker did not depress
    /// priority at all.
    fn gap_priority(cell: &AuditCell) -> (f64, bool) {
        let needs_setup = prerequisite_for(&cell.class, cell.depth) != Prerequisite::None;
        let setup_cost = match cell.depth {
            StateDepth::Stateless => 1.0,
            StateDepth::Authenticated => 2.0,
            StateDepth::MultiActor => 3.0,
            StateDepth::Lifecycle => 4.0,
        };
        let mut priority =
            cell.impact.base() * cell.depth.front_load_bonus() * cell.oracle.factor().max(0.0)
                / setup_cost;
        if cell.blocker.is_some() {
            priority *= 0.5;
        }
        (priority, needs_setup)
    }

    /// Gap ordering: priority descending, then surface, then class.
    /// (Surface, class) is unique per cell, so this is a total order
    /// and partial selection below picks exactly the same top-n a
    /// full sort would.
    fn ranked_cmp(a: &RankedGap<'_>, b: &RankedGap<'_>) -> std::cmp::Ordering {
        b.priority
            .partial_cmp(&a.priority)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cell.surface.cmp(&b.cell.surface))
            .then_with(|| a.cell.class.cmp(&b.cell.class))
    }

    fn ranked_gaps_unsorted(&self) -> Vec<RankedGap<'_>> {
        self.cells
            .values()
            .filter(|c| c.state.is_gap())
            .map(|cell| {
                let (priority, needs_setup) = Self::gap_priority(cell);
                RankedGap {
                    cell,
                    priority,
                    needs_setup,
                }
            })
            .collect()
    }

    /// Every gap cell ranked, borrowed — no string clones, no
    /// disclosure formatting for cells the caller will discard.
    fn ranked_gaps(&self) -> Vec<RankedGap<'_>> {
        let mut ranked = self.ranked_gaps_unsorted();
        ranked.sort_by(Self::ranked_cmp);
        ranked
    }

    fn owned_gap(ranked: &RankedGap<'_>) -> Gap {
        Gap {
            surface: ranked.cell.surface.clone(),
            class: ranked.cell.class.clone(),
            state: ranked.cell.state,
            priority: ranked.priority,
            needs_setup: ranked.needs_setup,
            prerequisite: prerequisite_for(&ranked.cell.class, ranked.cell.depth),
            blocker: ranked.cell.blocker.clone(),
            disclosure: disclosure_for(ranked.cell),
        }
    }

    /// Every gap, highest expected value first.
    ///
    /// Ordering mirrors the effort planner so the closing order of gaps matches
    /// the ordering used everywhere else — and so a cheap shallow gap never
    /// outranks a severe deep one by accident.
    pub fn gaps(&self) -> Vec<Gap> {
        self.ranked_gaps().iter().map(Self::owned_gap).collect()
    }

    /// How many gaps there are, without ranking or materializing any.
    pub fn gap_count(&self) -> usize {
        self.cells.values().filter(|c| c.state.is_gap()).count()
    }

    fn is_quick_win(cell: &AuditCell, needs_setup: bool) -> bool {
        // A cell with no oracle is not closable by a single experiment —
        // no observation would distinguish the hypothesis from its
        // rival — so it is not a quick win even when nothing blocks it.
        !needs_setup
            && cell.blocker.is_none()
            && cell.state.is_measurable_gap()
            && cell.oracle != super::effort_planner::OracleStrength::None
    }

    /// Gaps that a single experiment can close without new fixtures.
    pub fn quick_wins(&self) -> Vec<Gap> {
        self.ranked_gaps()
            .iter()
            .filter(|ranked| Self::is_quick_win(ranked.cell, ranked.needs_setup))
            .map(Self::owned_gap)
            .collect()
    }

    /// The top `limit` quick wins, in [`Self::quick_wins`] order.
    /// Partial selection over borrowed refs: discarded cells cost no
    /// clones and no disclosure formatting.
    pub fn quick_wins_top(&self, limit: usize) -> Vec<Gap> {
        if limit == 0 {
            return Vec::new();
        }
        let mut ranked: Vec<RankedGap<'_>> = self
            .ranked_gaps_unsorted()
            .into_iter()
            .filter(|ranked| Self::is_quick_win(ranked.cell, ranked.needs_setup))
            .collect();
        if ranked.len() > limit {
            // Partition so the first `limit` are the top `limit`
            // (total order, see `ranked_cmp`), then sort only those.
            ranked.select_nth_unstable_by(limit, Self::ranked_cmp);
            ranked.truncate(limit);
        }
        ranked.sort_by(Self::ranked_cmp);
        ranked.iter().map(Self::owned_gap).collect()
    }

    /// Gaps exercisable with the fixtures actually in hand: a gap
    /// cell whose prerequisite is satisfied and which carries no
    /// recorded blocker. This is the predicate the turn guard and
    /// `next` consume — actionable > 0 means the hunt continues,
    /// whatever the reply text shape.
    pub fn actionable_gaps(&self, availability: FixtureAvailability) -> Vec<Gap> {
        self.ranked_gaps()
            .iter()
            .filter(|ranked| {
                ranked.cell.blocker.is_none()
                    && availability
                        .satisfies(prerequisite_for(&ranked.cell.class, ranked.cell.depth))
            })
            .map(Self::owned_gap)
            .collect()
    }

    /// Top `limit` actionable gaps, ranked, without materializing the
    /// rest. Scans the full ranked list — a top-5 window whose cells
    /// are all parked must not hide the 6th actionable gap.
    pub fn actionable_gaps_top(&self, availability: FixtureAvailability, limit: usize) -> Vec<Gap> {
        self.ranked_gaps()
            .iter()
            .filter(|ranked| {
                ranked.cell.blocker.is_none()
                    && ranked.cell.state.is_measurable_gap()
                    && availability
                        .satisfies(prerequisite_for(&ranked.cell.class, ranked.cell.depth))
            })
            .take(limit)
            .map(Self::owned_gap)
            .collect()
    }

    /// (actionable, parked_auth, parked_other) counts over gap cells.
    /// Parked-auth cells wait on accounts/fixtures; parked-other wait
    /// on scope/OOB/tool/operator prerequisites or a recorded blocker.
    pub fn prerequisite_counts(&self, availability: FixtureAvailability) -> (usize, usize, usize) {
        let mut actionable = 0usize;
        let mut parked_auth = 0usize;
        let mut parked_other = 0usize;
        for cell in self.cells.values().filter(|c| c.state.is_gap()) {
            let prerequisite = prerequisite_for(&cell.class, cell.depth);
            if cell.blocker.is_none() && availability.satisfies(prerequisite) {
                actionable += 1;
            } else if prerequisite.is_account_shaped() {
                parked_auth += 1;
            } else {
                parked_other += 1;
            }
        }
        (actionable, parked_auth, parked_other)
    }

    /// Gaps that need provisioning first. These are the ones that must be
    /// started early, not discovered late.
    pub fn setup_gaps(&self) -> Vec<Gap> {
        self.ranked_gaps()
            .iter()
            .filter(|ranked| ranked.needs_setup || ranked.cell.blocker.is_some())
            .map(Self::owned_gap)
            .collect()
    }

    /// How many setup gaps there are, without materializing any.
    pub fn setup_gap_count(&self) -> usize {
        self.cells
            .values()
            .filter(|c| {
                c.state.is_gap()
                    && (prerequisite_for(&c.class, c.depth) != Prerequisite::None
                        || c.blocker.is_some())
            })
            .count()
    }

    /// One ranked pass producing every summary-facing gap view.
    pub fn gap_views(&self, quick_limit: usize) -> GapViews {
        let ranked = self.ranked_gaps();
        GapViews {
            total: ranked.len(),
            setup_count: ranked
                .iter()
                .filter(|ranked| ranked.needs_setup || ranked.cell.blocker.is_some())
                .count(),
            quick_wins: ranked
                .iter()
                .filter(|ranked| Self::is_quick_win(ranked.cell, ranked.needs_setup))
                .take(quick_limit)
                .map(Self::owned_gap)
                .collect(),
            markdown: self.markdown_from_ranked(&ranked),
        }
    }

    /// The limitations paragraph for a report: every material gap, stated
    /// plainly. A report that claims full coverage while this is non-empty is
    /// inaccurate, so this is what a caller should print rather than inventing
    /// prose.
    pub fn limitations_paragraph(&self) -> String {
        if self.cells.is_empty() {
            return "No coverage matrix has been planned; coverage is unknown.".to_string();
        }
        let gaps = self.ranked_gaps();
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
        let mut emitted_keys: std::collections::BTreeSet<(String, String)> =
            std::collections::BTreeSet::new();
        for gap in gaps.iter().take(20) {
            out.push_str(&format!("- {}\n", disclosure_for(gap.cell)));
            emitted_keys.insert((gap.cell.surface.clone(), gap.cell.class.clone()));
        }
        for gap in gaps.iter().skip(20) {
            if gap.cell.state == CellState::Invalid {
                let key = (gap.cell.surface.clone(), gap.cell.class.clone());
                if emitted_keys.insert(key) {
                    out.push_str(&format!("- {}\n", disclosure_for(gap.cell)));
                }
            }
        }
        let omitted = gaps
            .iter()
            .filter(|gap| {
                !emitted_keys.contains(&(gap.cell.surface.clone(), gap.cell.class.clone()))
            })
            .count();
        if omitted > 0 {
            out.push_str(&format!("- …and {} further unexercised cells.\n", omitted));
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
        // A settled source review is accounted for, but the wording must never
        // read as runtime proof. This is the line that appears in gaps.md, so
        // it is where the limitation has to live.
        CellState::SourceOnly => {
            "was settled from source; runtime behaviour was not exercised".to_string()
        }
        CellState::TestedHolds | CellState::TestedFails => "was exercised".to_string(),
    };
    format!("`{}` on `{}` {}", cell.class, cell.surface, why)
}

/// Impact, required state depth and oracle strength for a vulnerability class.
///
/// Seeding every class as `Unreached` is useless if they all share one
/// profile: the gap list sorts by expected value, and identical profiles sort
/// arbitrarily, so the highest-value classes become indistinguishable from
/// noise. These defaults encode the class's *ceiling* — the impact if the class
/// were broken, the state it needs to test, and how cleanly one experiment
/// answers it — so the ranked gap list points at the most valuable untested
/// class first. They are defaults, not measurements: a real
/// `ingest_control` verdict replaces the cell's state while leaving this
/// metadata.
pub fn class_cell_profile(slug: &str) -> (ImpactTier, StateDepth, OracleStrength) {
    use ImpactTier::{Critical, Limited, Negligible, Serious, Severe};
    use OracleStrength::{Direct, SideChannel, StateReadback};
    use StateDepth::{Authenticated, Lifecycle, MultiActor, Stateless};
    match slug {
        // Funds, identity or control at scale: the chain-completing classes.
        "idor"
        | "authorization"
        | "business-logic"
        | "race-condition"
        | "payment-manipulation"
        | "cross_tenant_access"
        // The classes that are the same wrong-actor boundary in a different
        // guise, or that cross it at scale.
        | "idor-write"
        | "mass-assignment"
        | "authorization-context-confusion"
        | "api-versioning-bypass"
        | "trpc-authorization"
        | "grpc-misconfig"
        | "scim-provisioning"
        | "sso-account-linking" => (Severe, MultiActor, Direct),
        "mfa"
        | "mfa-bypass"
        | "passkeys"
        | "saml-sso"
        | "oauth"
        | "authentication_bypass"
        | "authentication-bypass"
        | "session" => (Severe, Lifecycle, StateReadback),
        "sqli"
        | "sql-injection"
        | "command-injection"
        | "rce"
        | "deserialization"
        | "insecure-deserialization" => (Critical, Authenticated, Direct),
        "ssrf"
        | "xxe"
        | "ssti"
        | "template-injection"
        | "path-traversal"
        | "lfi"
        | "file-upload"
        | "request-smuggling"
        | "http-request-smuggling" => (Serious, Authenticated, Direct),
        "xss"
        | "dom-xss"
        | "csrf"
        | "cors"
        | "cors-misconfiguration"
        | "open-redirect"
        | "crlf"
        | "response-splitting" => (Serious, Stateless, Direct),
        "cache-poisoning"
        | "web-cache-deception"
        | "host-header-injection"
        | "password-reset"
        | "account-recovery"
        | "otp"
        | "anti-automation" => (Serious, Lifecycle, StateReadback),
        "subdomain-takeover" | "dns-takeover" | "dangling-dns" => (Serious, Stateless, Direct),
        "sensitive-data-exposure"
        | "information-disclosure"
        | "apikey-leak"
        | "secrets-exposure"
        | "excessive-data-exposure"
        // The artifact-exposure sweep: the *reachable* artifact is direct
        // evidence, and depending on what it leaks (credentials, source, a
        // backend store) the consequence is serious rather than cosmetic. An
        // open Firebase database or a readable `.env` is direct, stateless
        // proof; it does not need an authenticated state machine to demonstrate.
        | "exposure-artifacts" => (Serious, Stateless, Direct),
        "graphql"
        | "graphql-injection"
        | "nosql"
        | "nosql-injection"
        | "prototype-pollution"
        | "jwt"
        | "jwt_attack"
        | "jwt-attack" => (Serious, Authenticated, Direct),
        "race-condition-file" | "toctou" => (Severe, Lifecycle, SideChannel),
        "crypto-failures" | "cryptographic-weakness" | "insecurity" => {
            (Serious, Authenticated, SideChannel)
        }
        "input-validation"
        | "improper-input-validation"
        | "filter-bypass"
        | "encoding-bypass" => (Limited, Authenticated, Direct),
        "security-headers"
        | "misconfiguration"
        | "security-misconfiguration"
        | "hidden-surface"
        | "information-gathering"
        // New low/limited-impact and hardening classes keep the ranked gap list
        // honest: they belong on it, near the bottom, not at the middle default.
        | "clickjacking"
        | "csv-injection"
        | "log-injection"
        | "security-txt-misconfig"
        | "source-map-exposure"
        | "dependency-confusion"
        | "http-method-tampering"
        | "presigned-url-abuse"
        | "insecure-file-permissions"
        | "environment-bound-web3" => (Limited, Stateless, Direct),
        "cors_misconfiguration" => (Limited, Stateless, Direct),
        "waf-bypass" | "rate-limit-bypass" | "cache-deception" => (Limited, Stateless, SideChannel),
        // Arsenal-kit learn pass (2026-12-22): classes the 103-universe
        // missed, profiled by ceiling like the rest of the table.
        "webhook-forgery" | "idempotency-abuse" | "arbitrary-file-delete" => {
            (Severe, Lifecycle, StateReadback)
        }
        "refresh-token-abuse" | "default-credentials" | "type-juggling" => {
            (Severe, Lifecycle, Direct)
        }
        "remote-file-inclusion"
        | "soap-injection"
        | "reverse-proxy-path-confusion"
        | "known-cve-eol"
        | "llm-prompt-injection"
        | "mcp-tool-poisoning"
        | "cloud-iam-misconfiguration"
        | "kubernetes-exposure" => (Serious, Authenticated, Direct),
        "llm-output-handling" | "html-injection" | "mobile-exported-components" => {
            (Serious, Stateless, Direct)
        }
        // AI-surface incident classes, profiled by ceiling: exposed
        // inference/credentials/CI are stateless and severe; feature
        // authz/RAG/session differentials need actors to compare.
        "exposed-llm-endpoint" | "credential-exposure" | "cicd-workflow-injection" => {
            (Severe, Stateless, Direct)
        }
        "mcp-server-trust" | "model-dataset-supply-chain" | "llm-quota-abuse" => {
            (Serious, Stateless, Direct)
        }
        "ai-feature-authorization" | "rag-data-leakage" | "agent-session-hijack" => {
            (Severe, MultiActor, Direct)
        }
        "helpdesk-recovery-resistance" => (Severe, Lifecycle, Direct),
        "insecure-cookie-flags"
        | "css-injection"
        | "dangling-markup"
        | "tabnabbing"
        | "container-image-risk" => (Limited, Stateless, Direct),
        "timing-side-channel" => (Limited, Lifecycle, SideChannel),
        "environment-bound" | "coverage-checklist-unavailable" => {
            (Negligible, Lifecycle, OracleStrength::None)
        }
        // Unknown or newly added classes get a middle profile rather than the
        // floor: a class the checklist names but this table has not been taught
        // still deserves a place in the ranked gap list, not the bottom of it.
        _ => (Serious, Authenticated, Direct),
    }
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
    fn plan_surface_classes_seeds_the_full_shipped_universe() {
        // Regression: the audit matrix must name every class on the shipped
        // checklist, not only the eleven retrospective cells `plan_surface`
        // carries. Otherwise the classes the task graph never plans
        // (graphql, request-smuggling, race-condition, passkeys, ...) never
        // appear as gaps and a hunt can close its surface with them untried.
        let mut audit = GapAudit::new();
        audit.plan_surface("app.example.com");
        let retrospective = audit.class_count();
        audit.plan_surface_classes("app.example.com");
        let shipped = super::super::coverage_checklist::checklist_classes().len();
        assert!(
            audit.class_count() >= shipped,
            "matrix must cover the shipped class universe: {} cells < {shipped} classes",
            audit.class_count()
        );
        assert!(
            audit.class_count() > retrospective,
            "class seeding must add classes beyond the retrospective list"
        );
        // Every seeded class is an open gap, so the gap list names it.
        let gaps = audit.gaps();
        for slug in ["graphql", "request-smuggling", "race-condition", "passkeys"] {
            assert!(
                gaps.iter().any(|gap| gap.class == slug),
                "{slug} must appear as a gap"
            );
        }
    }

    #[test]
    fn plan_surface_classes_preserves_recorded_measurements() {
        let mut audit = GapAudit::new();
        audit.insert(cell("s", "sqli", CellState::TestedHolds));
        audit.plan_surface_classes("s");
        // The measured cell survives; the rest are seeded as unreached gaps.
        assert_eq!(
            audit.get("s", "sqli").unwrap().state,
            CellState::TestedHolds
        );
        assert_eq!(
            audit.get("s", "graphql").unwrap().state,
            CellState::Unreached
        );
        assert!(!audit.gaps().iter().any(|gap| gap.class == "sqli"));
        // Re-planning an already-planned surface is a no-op that
        // preserves measurements, and the range-based surface count
        // agrees with the cell total.
        let cells_before = audit.cell_count();
        audit.plan_surface_classes("s");
        assert_eq!(audit.cell_count(), cells_before);
        assert_eq!(audit.surface_cell_count("s"), cells_before);
        assert_eq!(audit.surface_cell_count("other.example.com"), 0);
        assert_eq!(
            audit.get("s", "sqli").unwrap().state,
            CellState::TestedHolds
        );
        assert_eq!(audit.cells().count(), cells_before);
    }

    #[test]
    fn class_profiles_rank_high_impact_classes_above_headers() {
        // Seeding every class with an identical profile would sort the gap
        // list arbitrarily; the per-class profile must make a severe class
        // outrank a hardening-only one.
        let (sqli_impact, _, sqli_oracle) = class_cell_profile("sqli");
        let (headers_impact, _, _) = class_cell_profile("security-headers");
        assert!(sqli_impact.base() > headers_impact.base());
        assert!(sqli_oracle.factor() > 0.0);
    }

    #[test]
    fn arsenal_learn_classes_have_profiles_not_the_default() {
        // The 24 classes added in the arsenal learn pass must rank by
        // ceiling: webhook forgery (funds) above tabnabbing (hardening).
        let (webhook, _, _) = class_cell_profile("webhook-forgery");
        let (tabnabbing, _, _) = class_cell_profile("tabnabbing");
        assert!(webhook.base() > tabnabbing.base());
        let (timing, _, oracle) = class_cell_profile("timing-side-channel");
        assert!(timing.base() < webhook.base());
        assert!(oracle.factor() > 0.0);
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
    fn source_only_settles_the_class_without_claiming_runtime_proof() {
        // A source-only assessment must be able to record its conclusion.
        // Without this state the only ways to account for a reviewed class were
        // `TestedHolds` (overstating it as runtime proof) or leaving it
        // `Unreached` (understating it as never examined). The state must count
        // as coverage so the gap list closes, while its disclosure still says
        // runtime behaviour was not exercised.
        assert!(CellState::SourceOnly.counts_as_coverage());
        assert!(!CellState::SourceOnly.is_gap());
        assert_eq!(CellState::SourceOnly.as_str(), "source_only");
        let cell = AuditCell::new(
            "app.example.com",
            "sqli",
            CellState::SourceOnly,
            ImpactTier::Critical,
            StateDepth::Authenticated,
            OracleStrength::Direct,
        );
        let disclosure = disclosure_for(&cell);
        assert!(
            disclosure.contains("from source") && disclosure.contains("runtime behaviour"),
            "a source-only disclosure must carry its limitation: {disclosure}"
        );
        assert!(
            !disclosure.contains("was exercised"),
            "source review must never read as runtime exercise: {disclosure}"
        );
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
    fn ai_surface_classes_classify_anon_and_actor_cells() {
        use crate::alphacode_security_core::ai_surface::AI_SURFACE_CLASSES;
        for class in AI_SURFACE_CLASSES {
            let (_, depth, _) = class_cell_profile(class.slug);
            let prereq = prerequisite_for(class.slug, depth);
            if class.anon_probeable {
                assert_eq!(prereq, Prerequisite::None, "{}", class.slug);
            }
            if class.anon_variant {
                assert!(ANON_VARIANT_CLASSES.contains(&class.slug), "{}", class.slug);
                assert_eq!(
                    prerequisite_for(&format!("{}:anon", class.slug), depth),
                    Prerequisite::None
                );
            }
        }
        // Actor differentials park behind two identities in full
        // form; their :anon siblings carry zero-account breadth.
        let (_, depth, _) = class_cell_profile("rag-data-leakage");
        assert_eq!(
            prerequisite_for("rag-data-leakage", depth),
            Prerequisite::TwoAccounts
        );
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
    fn count_top_and_views_match_the_full_gap_list() {
        // The count/top-n/one-pass variants exist only to avoid
        // materializing discarded cells; their output must be the
        // full list's output, including tie order (many cells share
        // a priority, so surface/class decide).
        let mut audit = GapAudit::new();
        for surface in ["b.example", "a.example", "c.example"] {
            audit.plan_surface_classes(surface);
        }
        audit.insert(cell("a.example", "sqli", CellState::TestedHolds));
        audit.insert(
            AuditCell::new(
                "a.example",
                "blocked-class",
                CellState::Invalid,
                ImpactTier::Severe,
                StateDepth::Stateless,
                OracleStrength::Direct,
            )
            .blocked_by("no fixture"),
        );
        let gaps = audit.gaps();
        assert_eq!(audit.gap_count(), gaps.len());
        assert_eq!(audit.setup_gap_count(), audit.setup_gaps().len());
        let quick = audit.quick_wins();
        for limit in [0, 1, 5, 8, quick.len(), quick.len() + 10] {
            let top = audit.quick_wins_top(limit);
            let expected: Vec<_> = quick.iter().take(limit).collect();
            assert_eq!(top.len(), expected.len(), "limit {limit}");
            for (got, want) in top.iter().zip(expected) {
                assert_eq!(got.surface, want.surface, "limit {limit}");
                assert_eq!(got.class, want.class, "limit {limit}");
                assert_eq!(got.priority, want.priority, "limit {limit}");
                assert_eq!(got.disclosure, want.disclosure, "limit {limit}");
            }
        }
        let views = audit.gap_views(8);
        assert_eq!(views.total, gaps.len());
        assert_eq!(views.setup_count, audit.setup_gaps().len());
        assert_eq!(views.markdown, audit.to_markdown());
        assert_eq!(
            views
                .quick_wins
                .iter()
                .map(|gap| (gap.surface.as_str(), gap.class.as_str()))
                .collect::<Vec<_>>(),
            quick
                .iter()
                .take(8)
                .map(|gap| (gap.surface.as_str(), gap.class.as_str()))
                .collect::<Vec<_>>()
        );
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
    fn invalid_gaps_are_not_omitted_by_top_twenty_cap() {
        let mut audit = GapAudit::new();
        for i in 0..25 {
            audit.insert(AuditCell::new(
                format!("s-{i:02}"),
                "sqli",
                CellState::Unreached,
                ImpactTier::Severe,
                StateDepth::Stateless,
                OracleStrength::Direct,
            ));
        }
        let blocker = "session expired";
        audit.insert(
            AuditCell::new(
                "s-zz",
                "custom-invalid",
                CellState::Invalid,
                ImpactTier::Negligible,
                StateDepth::Stateless,
                OracleStrength::Direct,
            )
            .blocked_by(blocker),
        );
        let md = audit.to_markdown();
        assert!(md.contains("custom-invalid"), "{md}");
        assert!(md.contains("invalid"), "{md}");
        assert!(md.contains(blocker), "{md}");

        let limits = audit.limitations_paragraph();
        assert!(limits.contains("custom-invalid"), "{limits}");
        assert!(limits.contains("invalid"), "{limits}");
        assert!(limits.contains(blocker), "{limits}");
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

    #[test]
    fn prerequisite_model_parks_only_dependent_cells() {
        // R18/R24: zero accounts parks authenticated/multi-actor cells
        // but anon variants and anon-probeable auth flows stay actionable.
        let mut audit = GapAudit::new();
        audit.plan_surface_classes("app.example.com");
        let none = FixtureAvailability::default();
        let (actionable, parked_auth, _parked_other) = audit.prerequisite_counts(none);
        assert!(
            actionable > 0,
            "zero-account hunt must have actionable breadth"
        );
        assert!(parked_auth > 0, "auth cells park, not vanish");
        let wins = audit.actionable_gaps_top(none, 200);
        assert!(wins.iter().all(|g| g.prerequisite == Prerequisite::None));
        assert!(
            wins.iter().any(|g| g.class == "idor:anon"),
            "idor anon variant actionable at zero accounts"
        );
        assert!(
            wins.iter().any(|g| g.class == "password-reset"),
            "password-reset anon-probeable at zero accounts"
        );
        assert!(
            !wins.iter().any(|g| g.class == "sqli"),
            "full sqli form is not a zero-account quick win"
        );
        assert!(wins.iter().any(|g| g.class == "sqli:anon"));
        // Quick wins agree: no Authenticated base class at zero accounts.
        assert!(
            audit
                .quick_wins()
                .iter()
                .all(|g| g.prerequisite == Prerequisite::None)
        );
        // Two accounts unpark the differential cells.
        let two = FixtureAvailability {
            accounts: 2,
            scope_installed: true,
            ..Default::default()
        };
        let (actionable_two, parked_two, _) = audit.prerequisite_counts(two);
        assert!(actionable_two > actionable);
        assert!(parked_two < parked_auth);
    }

    #[test]
    fn prerequisite_for_classifies_depths_and_anon() {
        assert_eq!(
            prerequisite_for("idor", StateDepth::MultiActor),
            Prerequisite::TwoAccounts
        );
        assert_eq!(
            prerequisite_for("idor:anon", StateDepth::MultiActor),
            Prerequisite::None
        );
        assert_eq!(
            prerequisite_for("oauth", StateDepth::Lifecycle),
            Prerequisite::None
        );
        assert_eq!(
            prerequisite_for("some-unknown-class", StateDepth::Authenticated),
            Prerequisite::OneAccount
        );
        assert_eq!(
            prerequisite_for("xss", StateDepth::Stateless),
            Prerequisite::None
        );
    }
}
