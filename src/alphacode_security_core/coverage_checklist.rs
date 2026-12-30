//! Coverage checklist as data (I-13).
//!
//! The hunt's honesty problem was never only depth — it was accounting.
//! Runs ended with findings listed and silence about everything else,
//! so "not found" and "never tried" were indistinguishable in the
//! report. This module is the class universe a hunt must account for,
//! shipped as data ([`coverage_checklist.json`], seeded from the OWASP
//! WSTG and the orchestrator's own class slugs) with a four-state
//! ledger per class: not-tried, tried, confirmed, or ruled-out — and
//! ruled-out is only recordable *with a reason*, because an unexplained
//! exclusion is how classes quietly vanish from a hunt.
//!
//! Slugs intentionally match the orchestrator's `vuln_class_for_task`
//! universe, so execution coverage recorded during a run maps onto
//! this list mechanically (see the orchestrator's
//! `coverage_checklist_section`) and the final report can name every
//! class that was never tried.
//!
//! Below the class ledger sits a second, finer one:
//! [`WstgCoverageLedger`], a row per OWASP WSTG test in the
//! `wstg-coverage` skill. Class-level accounting can still hide a
//! skipped test inside a "tried" class; the row ledger cannot —
//! every row ends a hunt passed, failed, blocked, not applicable,
//! or named silent.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

const CHECKLIST_JSON: &str = include_str!("coverage_checklist.json");

/// One vulnerability class on the checklist.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChecklistClass {
    /// Canonical slug; matches the orchestrator's class universe.
    pub slug: String,
    /// Human-readable class name, used in reports.
    pub name: String,
    /// Surfaces the class applies to: `web_app`, `api`, `auth`.
    pub surfaces: Vec<String>,
    /// OWASP WSTG section reference.
    pub wstg: String,
    /// One-line probe summary: the minimum honest test for the class.
    pub probe: String,
}

#[derive(Debug, Deserialize)]
struct ChecklistData {
    classes: Vec<ChecklistClass>,
}

/// Parse the shipped checklist. Split out so the sentinel below and the
/// `shipped_data_parses_with_unique_slugs` test exercise the same path.
fn parse_shipped_checklist() -> Result<Vec<ChecklistClass>, serde_json::Error> {
    serde_json::from_str::<ChecklistData>(CHECKLIST_JSON).map(|data| data.classes)
}

/// The class a hunt reports when the shipped checklist could not be
/// parsed at all. It exists so that a corrupt payload degrades into a
/// *named* gap instead of an empty ledger: an empty `Vec` renders as
/// "every class was at least attempted", which is precisely the false
/// claim this module exists to prevent.
fn unloadable_checklist_class(reason: &str) -> ChecklistClass {
    ChecklistClass {
        slug: "coverage-checklist-unavailable".to_string(),
        name: "Coverage checklist unavailable".to_string(),
        surfaces: vec!["web_app".to_string(), "api".to_string(), "auth".to_string()],
        wstg: "n/a".to_string(),
        probe: format!(
            "coverage_checklist.json did not parse ({reason}); treat every class as unexamined"
        ),
    }
}

fn all_classes() -> &'static [ChecklistClass] {
    static CLASSES: OnceLock<Vec<ChecklistClass>> = OnceLock::new();
    CLASSES.get_or_init(|| match parse_shipped_checklist() {
        Ok(classes) => classes,
        Err(err) => {
            crate::alphacode_logging::error(&format!(
                "coverage_checklist.json failed to parse; reporting every class as unexamined: {err}"
            ));
            vec![unloadable_checklist_class(&err.to_string())]
        }
    })
}

/// Every class in the shipped checklist, unfiltered.
pub fn checklist_classes() -> &'static [ChecklistClass] {
    all_classes()
}

/// Where a class stands in one hunt's accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassStatus {
    /// No test recorded. The default — and the state a report must
    /// name explicitly instead of implying coverage.
    NotTried,
    /// At least one real test ran; no confirmation either way yet.
    Tried,
    /// A finding in this class survived the evidence gate.
    Confirmed,
    /// Deliberately excluded, with the reason on record.
    RuledOut,
}

/// A per-hunt checklist ledger over the classes relevant to a surface
/// set. Statuses only move forward (not-tried → tried → confirmed);
/// ruling a class out is blocked once it is confirmed, because a
/// confirmed finding cannot be un-happened by bookkeeping.
#[derive(Debug, Clone)]
pub struct CoverageChecklist {
    classes: Vec<ChecklistClass>,
    status: BTreeMap<String, ClassStatus>,
    ruled_out_reasons: BTreeMap<String, String>,
}

impl CoverageChecklist {
    /// A checklist over every class that applies to at least one of
    /// `surfaces` (`web_app`, `api`, `auth`). Unknown surface names
    /// simply match nothing.
    pub fn for_surfaces(surfaces: &[&str]) -> Self {
        let classes = all_classes()
            .iter()
            .filter(|class| {
                class
                    .surfaces
                    .iter()
                    .any(|s| surfaces.contains(&s.as_str()))
            })
            .cloned()
            .collect();
        Self {
            classes,
            status: BTreeMap::new(),
            ruled_out_reasons: BTreeMap::new(),
        }
    }

    /// A checklist over the full class universe, regardless of surface.
    pub fn all() -> Self {
        Self::for_surfaces(&["web_app", "api", "auth"])
    }

    fn known(&self, slug: &str) -> bool {
        self.classes.iter().any(|class| class.slug == slug)
    }

    /// The classes this checklist covers, in checklist order.
    pub fn classes(&self) -> &[ChecklistClass] {
        &self.classes
    }

    /// Record that a real test for `slug` ran. Never downgrades a
    /// confirmed or ruled-out class.
    pub fn mark_tried(&mut self, slug: &str) {
        if !self.known(slug) {
            return;
        }
        let entry = self
            .status
            .entry(slug.to_string())
            .or_insert(ClassStatus::NotTried);
        if *entry == ClassStatus::NotTried {
            *entry = ClassStatus::Tried;
        }
    }

    /// Record a confirmed finding in `slug`. Confirmation is evidence,
    /// so it overrides tried/not-tried — but never a ruled-out record:
    /// if a class was excluded with a reason and then confirmed anyway,
    /// the exclusion record is stale and the caller should surface the
    /// contradiction rather than have it silently rewritten. (In
    /// practice the orchestrator marks confirmed from verified
    /// findings, which cannot exist for a class it never ran.)
    pub fn mark_confirmed(&mut self, slug: &str) {
        if !self.known(slug) {
            return;
        }
        if self.status.get(slug) == Some(&ClassStatus::RuledOut) {
            return;
        }
        self.status.insert(slug.to_string(), ClassStatus::Confirmed);
    }

    /// Exclude `slug` from this hunt, with the reason on record.
    /// Returns `false` — and records nothing — when the slug is not on
    /// this checklist, the reason is empty, or the class is already
    /// confirmed.
    pub fn rule_out(&mut self, slug: &str, reason: &str) -> bool {
        if !self.known(slug) || reason.trim().is_empty() {
            return false;
        }
        if self.status.get(slug) == Some(&ClassStatus::Confirmed) {
            return false;
        }
        self.status.insert(slug.to_string(), ClassStatus::RuledOut);
        self.ruled_out_reasons
            .insert(slug.to_string(), reason.trim().to_string());
        true
    }

    /// The recorded status of `slug`, or `None` when the slug is not
    /// on this checklist.
    pub fn status(&self, slug: &str) -> Option<ClassStatus> {
        if !self.known(slug) {
            return None;
        }
        Some(self.status_of(slug))
    }

    /// Status of a slug already known to be on the checklist: one
    /// map lookup, no 127-class linear `known` scan. Internal
    /// whole-checklist passes use this; routing them through
    /// [`Self::status`] made each pass quadratic in the class count
    /// (127 × 127 slug compares, several passes per render).
    fn status_of(&self, slug: &str) -> ClassStatus {
        self.status
            .get(slug)
            .copied()
            .unwrap_or(ClassStatus::NotTried)
    }

    /// The reason recorded for a ruled-out class, if any.
    pub fn ruled_out_reason(&self, slug: &str) -> Option<&str> {
        self.ruled_out_reasons.get(slug).map(String::as_str)
    }

    /// Classes with no test recorded — the report's named gaps.
    pub fn not_tried(&self) -> Vec<&ChecklistClass> {
        self.classes
            .iter()
            .filter(|class| self.status_of(&class.slug) == ClassStatus::NotTried)
            .collect()
    }

    /// The next class the hunt should prefer: the first not-tried
    /// class in checklist order. The checklist is ordered so that
    /// high-yield classes come first, which makes "prefer untried"
    /// a concrete choice rather than a slogan.
    pub fn next_untried(&self) -> Option<&ChecklistClass> {
        self.classes
            .iter()
            .find(|class| self.status_of(&class.slug) == ClassStatus::NotTried)
    }

    /// Render the ledger as a report section. Not-tried classes are
    /// listed **by name** — a count alone would let a reader believe
    /// the gaps are minor without seeing which classes they are.
    pub fn render_markdown(&self) -> String {
        let mut md = String::from("## Coverage checklist (class accounting)\n\n");
        let by_status = |want: ClassStatus| {
            self.classes
                .iter()
                .filter(|class| self.status_of(&class.slug) == want)
                .collect::<Vec<_>>()
        };
        let confirmed = by_status(ClassStatus::Confirmed);
        if !confirmed.is_empty() {
            md.push_str("Confirmed:\n");
            for class in &confirmed {
                md.push_str(&format!("- {} (`{}`)\n", class.name, class.slug));
            }
            md.push('\n');
        }
        let tried = by_status(ClassStatus::Tried);
        if !tried.is_empty() {
            md.push_str("Tried, no confirmation:\n");
            for class in &tried {
                md.push_str(&format!("- {} (`{}`)\n", class.name, class.slug));
            }
            md.push('\n');
        }
        let ruled_out = by_status(ClassStatus::RuledOut);
        if !ruled_out.is_empty() {
            md.push_str("Ruled out:\n");
            for class in &ruled_out {
                let reason = self
                    .ruled_out_reason(&class.slug)
                    .unwrap_or("no reason recorded");
                md.push_str(&format!("- {} (`{}`) — {reason}\n", class.name, class.slug));
            }
            md.push('\n');
        }
        let not_tried = self.not_tried();
        if not_tried.is_empty() {
            md.push_str("Not tried: none — every class on the checklist was at least attempted.\n");
        } else {
            md.push_str(
                "Not tried (no test recorded — these classes are unexamined, not clean):\n",
            );
            for class in &not_tried {
                md.push_str(&format!(
                    "- {} (`{}`, {}) — {}\n",
                    class.name, class.slug, class.wstg, class.probe
                ));
            }
            // Name the next class to attempt and the minimum honest probe for
            // it. Listing the gaps makes "not tried" honest; pointing at the
            // next one makes it actionable, so a hunt that reads this section
            // knows where to go instead of stopping on the report.
            if let Some(next) = self.next_untried() {
                md.push_str(&format!(
                    "\nNext class to attempt: **{}** (`{}`) — {}. `{}` per the checklist order; load its playbook before testing.\n",
                    next.name, next.slug, next.probe, next.wstg
                ));
            }
        }
        // Class accounting is coarser than WSTG row accounting: one class can
        // span several rows, so a class list can hide individual untested rows.
        // State the row count explicitly rather than implying the class list
        // is the whole ledger.
        md.push_str(&format!(
            "\nWSTG row accounting: this hunt records class-level results, not the \
             per-row statuses for the {} tracked WSTG test rows. Rows not covered \
             by a confirmed or tried class above are unexamined (silent), not \
             passing.\n",
            WSTG_ROW_IDS.len()
        ));
        md
    }
}

/// The WSTG test-row IDs a hunt must account for, seeded from the
/// `wstg-coverage` skill
/// (`src/alphacode_base/bundled_skills/bugbounty/wstg-coverage/SKILL.md`).
/// This list and that skill are two views of the same universe: if
/// the skill gains or drops a row, this list must change with it.
/// Regenerate the skill's side with:
///
/// ```text
/// grep -oE '\b(INFO|CONF|IDNT|ATHN|ATHZ|SESS|INPV|ERRH|CRYP|BUSL|CLNT|APIT)-[0-9]{2}\b' SKILL.md | sort -u
/// ```
///
/// The gaps are deliberate, not typos — the skill scopes out rows
/// such as CLNT-08, CONF-09, INFO-08/09 and INPV-02/09/10/16, and
/// carries no APIT rows at all. A row the skill does not teach is
/// not a row the ledger may silently demand.
pub const WSTG_ROW_IDS: &[&str] = &[
    // Authentication (ATHN) and authorization (ATHZ).
    "ATHN-01", "ATHN-02", "ATHN-03", "ATHN-04", "ATHN-05", "ATHN-06", "ATHN-07", "ATHN-08",
    "ATHN-09", "ATHN-10", "ATHZ-01", "ATHZ-02", "ATHZ-03", "ATHZ-04",
    // Business logic (BUSL).
    "BUSL-01", "BUSL-02", "BUSL-03", "BUSL-04", "BUSL-05", "BUSL-06", "BUSL-07", "BUSL-08",
    // Client-side (CLNT); no CLNT-08 in the skill.
    "CLNT-01", "CLNT-02", "CLNT-03", "CLNT-04", "CLNT-05", "CLNT-06", "CLNT-07", "CLNT-09",
    "CLNT-10", "CLNT-11", "CLNT-12", "CLNT-13",
    // Configuration (CONF); no CONF-09 in the skill.
    "CONF-01", "CONF-02", "CONF-03", "CONF-04", "CONF-05", "CONF-06", "CONF-07", "CONF-08",
    "CONF-10", "CONF-11", // Cryptography (CRYP) and error handling (ERRH).
    "CRYP-01", "CRYP-02", "CRYP-03", "CRYP-04", "ERRH-01", "ERRH-02",
    // Identity management (IDNT).
    "IDNT-01", "IDNT-02", "IDNT-03", "IDNT-04", "IDNT-05",
    // Information gathering (INFO); no INFO-08/09 in the skill.
    "INFO-01", "INFO-02", "INFO-03", "INFO-04", "INFO-05", "INFO-06", "INFO-07", "INFO-10",
    // Input validation (INPV); no INPV-02/09/10/16 in the skill.
    "INPV-01", "INPV-03", "INPV-04", "INPV-05", "INPV-06", "INPV-07", "INPV-08", "INPV-11",
    "INPV-12", "INPV-13", "INPV-14", "INPV-15", "INPV-17", "INPV-18", "INPV-19",
    // Session management (SESS).
    "SESS-01", "SESS-02", "SESS-03", "SESS-04", "SESS-05", "SESS-06", "SESS-07", "SESS-08",
    "SESS-09",
];

/// Where one WSTG test row stands in a hunt's accounting.
///
/// Note the polarity flip versus a test suite: here the *target*
/// passes or fails the row. [`WstgRowState::Failed`] means a
/// vulnerability was confirmed on that row — it is the finding
/// state, not a broken test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WstgRowState {
    /// No outcome recorded. The default, and the state a report
    /// must name as unexamined rather than imply coverage: a silent
    /// row is a hole in the hunt, not a clean result.
    #[default]
    Unaccounted,
    /// The row's test ran and the target held.
    Passed,
    /// A vulnerability was confirmed on this row, with the evidence
    /// on record. Terminal: a confirmed finding cannot be
    /// bookkept away into passed, blocked, or not-applicable.
    Failed,
    /// The row could not be tested, with the reason on record
    /// (missing account, scope exclusion, dead surface, …).
    Blocked,
    /// The row does not apply to this target, with the reason on
    /// record. Reason-required for the same cause as ruled-out
    /// classes: an unexplained exclusion is how rows vanish.
    NotApplicable,
}

impl WstgRowState {
    /// Short label for reports, spelled out so a reader never has
    /// to guess which way "failed" points.
    pub fn label(self) -> &'static str {
        match self {
            WstgRowState::Unaccounted => "unaccounted",
            WstgRowState::Passed => "passed",
            WstgRowState::Failed => "failed (vulnerability confirmed)",
            WstgRowState::Blocked => "blocked",
            WstgRowState::NotApplicable => "not applicable",
        }
    }
}

/// Row tallies for one ledger, for report summaries and progress
/// checks. `unaccounted` is the silent-row count: the number that
/// must reach zero before a hunt may call its coverage complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WstgRowCounts {
    pub total: usize,
    pub unaccounted: usize,
    pub passed: usize,
    pub failed: usize,
    pub blocked: usize,
    pub not_applicable: usize,
}

/// A per-hunt ledger over every WSTG row in [`WSTG_ROW_IDS`].
///
/// Seeded complete and silent: a fresh ledger accounts for nothing,
/// so completeness has to be earned row by row instead of being
/// the default a short hunt inherits. Unknown IDs are rejected
/// outright — inventing a row (a typo'd `INPV-02`, a hallucinated
/// `APIT-01`) must never inflate the accounted count.
#[derive(Debug, Clone, Default)]
pub struct WstgCoverageLedger {
    states: BTreeMap<&'static str, WstgRowState>,
    /// Evidence for failed rows, reason for blocked/not-applicable.
    notes: BTreeMap<&'static str, String>,
}

impl WstgCoverageLedger {
    /// A fresh ledger: every seeded row [`WstgRowState::Unaccounted`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Every row ID this ledger accounts for, in seed order.
    pub fn row_ids(&self) -> &'static [&'static str] {
        WSTG_ROW_IDS
    }

    /// The canonical `'static` form of `id`, or `None` when the row
    /// is not in the seeded universe.
    fn canonical(id: &str) -> Option<&'static str> {
        WSTG_ROW_IDS.iter().copied().find(|row| *row == id)
    }

    /// Whether `from → to` is a move the ledger allows. Failed is
    /// terminal (re-marking failed only refreshes the evidence);
    /// passed may still become failed when a later test confirms
    /// what an earlier one missed, but may not be reclassified as
    /// blocked or not-applicable — a row that was tested and held
    /// was, by construction, testable and applicable.
    fn transition_allowed(from: WstgRowState, to: WstgRowState) -> bool {
        match from {
            WstgRowState::Failed => to == WstgRowState::Failed,
            WstgRowState::Passed => matches!(to, WstgRowState::Passed | WstgRowState::Failed),
            _ => true,
        }
    }

    fn mark(&mut self, id: &str, to: WstgRowState, note: Option<&str>) -> bool {
        let Some(row) = Self::canonical(id) else {
            return false;
        };
        let from = self
            .states
            .get(row)
            .copied()
            .unwrap_or(WstgRowState::Unaccounted);
        if !Self::transition_allowed(from, to) {
            return false;
        }
        self.states.insert(row, to);
        match note {
            Some(note) => {
                self.notes.insert(row, note.trim().to_string());
            }
            None => {
                // A pass carries no note; drop any stale blocked /
                // not-applicable reason so the report never explains
                // a state the row no longer holds.
                self.notes.remove(row);
            }
        }
        true
    }

    /// Record that `id`'s test ran and the target held. Returns
    /// `false` for an unknown ID or a row already failed.
    pub fn mark_passed(&mut self, id: &str) -> bool {
        self.mark(id, WstgRowState::Passed, None)
    }

    /// Record a confirmed vulnerability on `id`. `evidence` is
    /// required and must be non-empty: a failed row without
    /// evidence is a claim, not a finding. Returns `false` — and
    /// records nothing — for an unknown ID or empty evidence.
    pub fn mark_failed(&mut self, id: &str, evidence: &str) -> bool {
        if evidence.trim().is_empty() {
            return false;
        }
        self.mark(id, WstgRowState::Failed, Some(evidence))
    }

    /// Record that `id` could not be tested, with the reason on
    /// record. Returns `false` for an unknown ID, an empty reason,
    /// or a row already passed/failed.
    pub fn mark_blocked(&mut self, id: &str, reason: &str) -> bool {
        if reason.trim().is_empty() {
            return false;
        }
        self.mark(id, WstgRowState::Blocked, Some(reason))
    }

    /// Record that `id` does not apply to this target, with the
    /// reason on record. Returns `false` for an unknown ID, an
    /// empty reason, or a row already passed/failed.
    pub fn mark_not_applicable(&mut self, id: &str, reason: &str) -> bool {
        if reason.trim().is_empty() {
            return false;
        }
        self.mark(id, WstgRowState::NotApplicable, Some(reason))
    }

    /// The recorded state of `id`, or `None` when the row is not in
    /// the seeded universe.
    pub fn state(&self, id: &str) -> Option<WstgRowState> {
        let row = Self::canonical(id)?;
        Some(
            self.states
                .get(row)
                .copied()
                .unwrap_or(WstgRowState::Unaccounted),
        )
    }

    /// The note on record for `id`: the evidence for a failed row,
    /// the reason for a blocked or not-applicable one.
    pub fn reason(&self, id: &str) -> Option<&str> {
        let row = Self::canonical(id)?;
        self.notes.get(row).map(String::as_str)
    }

    /// Rows with no outcome recorded — the hunt's named holes, in
    /// seed order.
    pub fn silent_rows(&self) -> Vec<&'static str> {
        WSTG_ROW_IDS
            .iter()
            .copied()
            .filter(|row| self.state(row) == Some(WstgRowState::Unaccounted))
            .collect()
    }

    /// Whether every row is accounted for: zero silent rows.
    /// Complete is not clean — a complete ledger may still carry
    /// failed and blocked rows; it only certifies that nothing was
    /// left unexamined without a word.
    pub fn is_complete(&self) -> bool {
        self.silent_rows().is_empty()
    }

    /// Tallies by state across the seeded universe.
    pub fn counts(&self) -> WstgRowCounts {
        let mut counts = WstgRowCounts {
            total: WSTG_ROW_IDS.len(),
            ..WstgRowCounts::default()
        };
        for row in WSTG_ROW_IDS {
            match self.state(row) {
                Some(WstgRowState::Unaccounted) => counts.unaccounted += 1,
                Some(WstgRowState::Passed) => counts.passed += 1,
                Some(WstgRowState::Failed) => counts.failed += 1,
                Some(WstgRowState::Blocked) => counts.blocked += 1,
                Some(WstgRowState::NotApplicable) => counts.not_applicable += 1,
                None => unreachable!("seeded row {row} must resolve to a state"),
            }
        }
        counts
    }

    /// Render the ledger as a report section. Every non-passed row
    /// is listed by ID, state, and its evidence/reason; passed rows
    /// are a count only, because they need no follow-up. Silent
    /// rows are named one by one as unexamined — a bare count
    /// would let a reader assume the gaps are minor without seeing
    /// which tests never ran.
    pub fn render_markdown(&self) -> String {
        let counts = self.counts();
        let mut md = String::from("## WSTG coverage ledger (test-row accounting)\n\n");
        md.push_str(&format!(
            "{} rows: {} passed, {} failed (vulnerability confirmed), {} blocked, \
             {} not applicable, {} unaccounted (silent).\n\n",
            counts.total,
            counts.passed,
            counts.failed,
            counts.blocked,
            counts.not_applicable,
            counts.unaccounted
        ));
        let section = |md: &mut String, heading: &str, want: WstgRowState| {
            let rows: Vec<&str> = WSTG_ROW_IDS
                .iter()
                .copied()
                .filter(|row| self.state(row) == Some(want))
                .collect();
            if rows.is_empty() {
                return;
            }
            md.push_str(heading);
            md.push('\n');
            for row in rows {
                let note = self.reason(row).unwrap_or("no reason recorded");
                md.push_str(&format!("- `{row}` — {} — {note}\n", want.label()));
            }
            md.push('\n');
        };
        section(
            &mut md,
            "Failed — vulnerability confirmed on this row:",
            WstgRowState::Failed,
        );
        section(&mut md, "Blocked:", WstgRowState::Blocked);
        section(&mut md, "Not applicable:", WstgRowState::NotApplicable);
        let silent = self.silent_rows();
        if silent.is_empty() {
            md.push_str(
                "Silent rows: none — every WSTG row is accounted for \
                 (accounted is not the same as clean; see failed/blocked above).\n",
            );
        } else {
            md.push_str("Silent rows (unaccounted — these tests are unexamined, not clean):\n");
            for row in silent {
                md.push_str(&format!(
                    "- `{row}` — {} — no test recorded\n",
                    WstgRowState::Unaccounted.label()
                ));
            }
        }
        md
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_data_parses_with_unique_slugs() {
        // The runtime loader degrades to a single sentinel class on a
        // parse failure, so it cannot fail a test. Assert the shipped
        // data itself parses before trusting anything derived from it.
        parse_shipped_checklist().expect("coverage_checklist.json must parse; it is shipped data");
        let classes = checklist_classes();
        assert!(
            classes.len() >= 30,
            "checklist should cover the class universe"
        );
        // The hunt is meant to sweep the *full* WSTG-width universe, not the
        // historical ~30-class subset. A later edit that quietly trims the list
        // would re-open the exact gap this file exists to prevent — classes the
        // hunt can never account for because it never knew to try them — so the
        // floor is asserted, not just a ">0" sanity check.
        assert!(
            classes.len() >= 137,
            "checklist must name 137+ classes (found {}): the sweep can only close \
             what it accounts for",
            classes.len()
        );
        // Spot-check that the checklist spans the depth surfaces, not just the
        // classic web classes: authorization depth, injection families beyond
        // SQL, realtime, and modern framework surfaces must all be present.
        for required in [
            "idor-write",
            "mass-assignment",
            "command-injection",
            "ldap-injection",
            "websocket-authz",
            "graphql-introspection",
            "zip-slip",
            "scim-provisioning",
            "session-fixation",
            "host-header-injection",
            "webhook-forgery",
            "known-cve-eol",
            "llm-prompt-injection",
            "mcp-tool-poisoning",
            "exposed-llm-endpoint",
            "mcp-server-trust",
            "ai-feature-authorization",
            "rag-data-leakage",
            "model-dataset-supply-chain",
            "cicd-workflow-injection",
            "credential-exposure",
            "helpdesk-recovery-resistance",
            "llm-quota-abuse",
            "agent-session-hijack",
            "kubernetes-exposure",
        ] {
            assert!(
                classes.iter().any(|c| c.slug == required),
                "checklist is missing required class '{required}'"
            );
        }
        let mut slugs: Vec<&str> = classes.iter().map(|c| c.slug.as_str()).collect();
        let total = slugs.len();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), total, "slugs must be unique");
        for class in classes {
            assert!(!class.name.is_empty(), "class {} needs a name", class.slug);
            assert!(
                !class.surfaces.is_empty(),
                "class {} needs a surface",
                class.slug
            );
            assert!(
                !class.probe.is_empty(),
                "class {} needs a probe",
                class.slug
            );
        }
    }

    #[test]
    fn checklist_covers_the_orchestrator_class_universe() {
        // The slugs `vuln_class_for_task` can produce. If the
        // orchestrator grows a class, this test is the reminder that
        // the checklist data must grow with it.
        const ORCHESTRATOR_SLUGS: &[&str] = &[
            "idor",
            "authorization",
            "xss",
            "sqli",
            "ssrf",
            "csrf",
            "ssti",
            "xxe",
            "jwt",
            "cors",
            "open-redirect",
            "path-traversal",
            "nosql",
            "graphql",
            "file-upload",
            "request-smuggling",
            "cache-poisoning",
            "prototype-pollution",
            "race-condition",
            "oauth",
            "otp",
            "mfa",
            "saml-sso",
            "passkeys",
            "business-logic",
            "deserialization",
            "crlf",
            "subdomain-takeover",
            "apikey-leak",
            "security-headers",
        ];
        let known: Vec<&str> = checklist_classes()
            .iter()
            .map(|c| c.slug.as_str())
            .collect();
        for slug in ORCHESTRATOR_SLUGS {
            assert!(
                known.contains(slug),
                "checklist is missing orchestrator class {slug}"
            );
        }
    }

    #[test]
    fn surfaces_filter_the_checklist() {
        let auth_only = CoverageChecklist::for_surfaces(&["auth"]);
        assert!(auth_only.status("oauth").is_some());
        assert!(
            auth_only.status("xss").is_none(),
            "xss is not an auth-surface class"
        );
        let all = CoverageChecklist::all();
        assert!(all.status("xss").is_some());
    }

    #[test]
    fn statuses_only_move_forward() {
        let mut checklist = CoverageChecklist::all();
        assert_eq!(checklist.status("sqli"), Some(ClassStatus::NotTried));
        checklist.mark_tried("sqli");
        assert_eq!(checklist.status("sqli"), Some(ClassStatus::Tried));
        checklist.mark_confirmed("sqli");
        assert_eq!(checklist.status("sqli"), Some(ClassStatus::Confirmed));
        // A later "tried" must not downgrade the confirmation.
        checklist.mark_tried("sqli");
        assert_eq!(checklist.status("sqli"), Some(ClassStatus::Confirmed));
        // Unknown slugs are ignored, not invented.
        checklist.mark_tried("not-a-class");
        assert_eq!(checklist.status("not-a-class"), None);
    }

    #[test]
    fn ruling_out_requires_a_reason_and_yields_to_confirmation() {
        let mut checklist = CoverageChecklist::all();
        assert!(
            !checklist.rule_out("xxe", "  "),
            "empty reason must not record"
        );
        assert_eq!(checklist.status("xxe"), Some(ClassStatus::NotTried));
        assert!(checklist.rule_out("xxe", "no XML surface in scope"));
        assert_eq!(checklist.status("xxe"), Some(ClassStatus::RuledOut));
        assert_eq!(
            checklist.ruled_out_reason("xxe"),
            Some("no XML surface in scope")
        );
        // A confirmed class cannot be ruled out after the fact.
        checklist.mark_confirmed("sqli");
        assert!(!checklist.rule_out("sqli", "changed my mind"));
        assert_eq!(checklist.status("sqli"), Some(ClassStatus::Confirmed));
    }

    #[test]
    fn next_untried_prefers_checklist_order_and_skips_accounted_classes() {
        let mut checklist = CoverageChecklist::all();
        let first = checklist
            .next_untried()
            .expect("fresh checklist has gaps")
            .slug
            .clone();
        checklist.mark_tried(&first);
        let second = checklist.next_untried().expect("still gaps").slug.clone();
        assert_ne!(first, second);
        assert!(!checklist.not_tried().iter().any(|c| c.slug == first));
    }

    #[test]
    fn render_names_the_not_tried_classes() {
        let mut checklist = CoverageChecklist::all();
        checklist.mark_confirmed("idor");
        let md = checklist.render_markdown();
        assert!(
            md.contains("Insecure direct object reference"),
            "confirmed listed by name"
        );
        assert!(md.contains("Not tried"), "gaps section present");
        // An untried class appears by name in the gaps, not as a count.
        assert!(md.contains("Server-side request forgery"));
        assert!(md.contains("unexamined, not clean"));
        // The report points at the next class to attempt, so the ledger is
        // actionable and not just a list of what was missed.
        assert!(
            md.contains("Next class to attempt:"),
            "gaps section names the next class to attempt"
        );
    }

    #[test]
    fn render_states_the_wstg_row_accounting_honestly() {
        // Class-level accounting must not read as full WSTG row coverage.
        let md = CoverageChecklist::all().render_markdown();
        assert!(md.contains("WSTG row accounting"), "{md}");
        assert!(md.contains("silent"), "{md}");
        assert!(
            md.contains(&WSTG_ROW_IDS.len().to_string()),
            "the row count must be named, not implied"
        );
    }

    #[test]
    fn render_omits_next_class_once_every_class_is_accounted_for() {
        let mut checklist = CoverageChecklist::all();
        // Rule every class out with a reason so nothing remains not-tried.
        let slugs: Vec<String> = checklist
            .classes
            .iter()
            .map(|class| class.slug.clone())
            .collect();
        for slug in slugs {
            checklist.rule_out(&slug, "test accounting");
        }
        let md = checklist.render_markdown();
        assert!(md.contains("Not tried: none"));
        assert!(
            !md.contains("Next class to attempt:"),
            "an exhausted ledger must not name a next class"
        );
    }

    #[test]
    fn wstg_ledger_seeds_all_87_skill_rows() {
        // 87 is the row count of the wstg-coverage skill, verified
        // by grepping its SKILL.md for row IDs (see WSTG_ROW_IDS).
        // If the skill's universe changes, this number and the seed
        // list change together — that is the point of pinning it.
        assert_eq!(WSTG_ROW_IDS.len(), 87);
        let mut rows: Vec<&str> = WSTG_ROW_IDS.to_vec();
        rows.sort_unstable();
        rows.dedup();
        assert_eq!(rows.len(), 87, "row IDs must be unique");
        let ledger = WstgCoverageLedger::new();
        assert_eq!(ledger.row_ids().len(), 87);
        assert_eq!(ledger.counts().total, 87);
        // Boundaries of each family, and the skill's deliberate gaps.
        for present in [
            "ATHN-01", "ATHN-10", "ATHZ-04", "BUSL-08", "CLNT-13", "CONF-11", "CRYP-04", "ERRH-02",
            "IDNT-05", "INFO-10", "INPV-19", "SESS-09",
        ] {
            assert!(ledger.state(present).is_some(), "{present} must be seeded");
        }
        for absent in [
            "CLNT-08", "CONF-09", "INFO-08", "INFO-09", "INPV-02", "INPV-09", "INPV-10", "INPV-16",
            "APIT-01",
        ] {
            assert!(
                ledger.state(absent).is_none(),
                "{absent} is not in the skill"
            );
        }
    }

    #[test]
    fn wstg_rows_are_silent_by_default() {
        assert_eq!(WstgRowState::default(), WstgRowState::Unaccounted);
        for ledger in [WstgCoverageLedger::new(), WstgCoverageLedger::default()] {
            assert_eq!(ledger.silent_rows().len(), 87);
            assert!(!ledger.is_complete());
            assert_eq!(ledger.state("ATHN-01"), Some(WstgRowState::Unaccounted));
            assert_eq!(ledger.state("NOPE-99"), None);
            let counts = ledger.counts();
            assert_eq!(counts.unaccounted, 87);
            assert_eq!(
                counts.passed + counts.failed + counts.blocked + counts.not_applicable,
                0
            );
        }
    }

    #[test]
    fn wstg_marks_require_reasons_and_reject_unknown_ids() {
        let mut ledger = WstgCoverageLedger::new();
        // Empty evidence/reason records nothing.
        assert!(!ledger.mark_failed("INPV-05", "  "));
        assert!(!ledger.mark_blocked("ATHN-07", ""));
        assert!(!ledger.mark_not_applicable("SESS-09", " \t"));
        assert_eq!(ledger.state("INPV-05"), Some(WstgRowState::Unaccounted));
        assert_eq!(ledger.state("ATHN-07"), Some(WstgRowState::Unaccounted));
        assert_eq!(ledger.state("SESS-09"), Some(WstgRowState::Unaccounted));
        // Unknown IDs are rejected, never invented.
        assert!(!ledger.mark_passed("INPV-02"));
        assert!(!ledger.mark_failed("APIT-01", "evidence"));
        assert!(!ledger.mark_blocked("XXXX-01", "reason"));
        assert!(!ledger.mark_not_applicable("ATHN-11", "reason"));
        assert_eq!(ledger.silent_rows().len(), 87);
        // Valid marks record state and note.
        assert!(ledger.mark_failed("INPV-05", "boolean-based blind, req #42"));
        assert_eq!(ledger.state("INPV-05"), Some(WstgRowState::Failed));
        assert_eq!(
            ledger.reason("INPV-05"),
            Some("boolean-based blind, req #42")
        );
        assert!(ledger.mark_blocked("ATHN-07", "no second account in scope"));
        assert_eq!(ledger.state("ATHN-07"), Some(WstgRowState::Blocked));
        assert_eq!(ledger.reason("ATHN-07"), Some("no second account in scope"));
        assert!(ledger.mark_not_applicable("SESS-09", "stateless bearer tokens only"));
        assert_eq!(ledger.state("SESS-09"), Some(WstgRowState::NotApplicable));
        assert!(ledger.mark_passed("INFO-01"));
        assert_eq!(ledger.state("INFO-01"), Some(WstgRowState::Passed));
        // A confirmed row cannot be bookkept away; a passed row can
        // still be confirmed failed by a later test.
        assert!(!ledger.mark_passed("INPV-05"));
        assert!(!ledger.mark_blocked("INPV-05", "changed my mind"));
        assert!(!ledger.mark_not_applicable("INPV-05", "changed my mind"));
        assert_eq!(ledger.state("INPV-05"), Some(WstgRowState::Failed));
        assert!(ledger.mark_failed("INFO-01", "version banner leaks build id"));
        assert_eq!(ledger.state("INFO-01"), Some(WstgRowState::Failed));
    }

    #[test]
    fn wstg_ledger_is_complete_only_when_every_row_is_accounted() {
        let mut ledger = WstgCoverageLedger::new();
        let (last, rest) = WSTG_ROW_IDS.split_last().expect("seeded rows");
        for row in rest {
            assert!(ledger.mark_passed(row));
        }
        assert!(!ledger.is_complete(), "one silent row is not complete");
        assert_eq!(ledger.silent_rows(), vec![*last]);
        assert!(ledger.mark_not_applicable(last, "test accounting"));
        assert!(ledger.is_complete());
        assert!(ledger.silent_rows().is_empty());
        let counts = ledger.counts();
        assert_eq!(counts.unaccounted, 0);
        assert_eq!(counts.passed + counts.not_applicable, counts.total);
    }

    #[test]
    fn wstg_render_names_silent_rows_as_unexamined() {
        let mut ledger = WstgCoverageLedger::new();
        assert!(ledger.mark_passed("ATHN-01"));
        assert!(ledger.mark_failed("INPV-05", "boolean-based blind, req #42"));
        assert!(ledger.mark_blocked("ATHN-07", "no second account in scope"));
        assert!(ledger.mark_not_applicable("SESS-09", "stateless bearer tokens only"));
        let md = ledger.render_markdown();
        // Every non-passed row is listed by ID, state, and note.
        assert!(md.contains(
            "`INPV-05` — failed (vulnerability confirmed) — boolean-based blind, req #42"
        ));
        assert!(md.contains("`ATHN-07` — blocked — no second account in scope"));
        assert!(md.contains("`SESS-09` — not applicable — stateless bearer tokens only"));
        // Silent rows are named as unexamined, one by one — not a count.
        assert!(md.contains("unexamined, not clean"));
        assert!(md.contains("`BUSL-01` — unaccounted — no test recorded"));
        // Passed rows are a count only, never listed as gaps.
        assert!(!md.contains("`ATHN-01`"));
        // A fully accounted ledger says so and names nothing unexamined.
        for row in ledger.silent_rows() {
            assert!(ledger.mark_passed(row));
        }
        let md = ledger.render_markdown();
        assert!(md.contains("Silent rows: none"));
        assert!(!md.contains("unexamined"));
    }
}
