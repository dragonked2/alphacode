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
            tracing::error!(
                error = %err,
                "coverage_checklist.json failed to parse; reporting every class as unexamined"
            );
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
        Some(
            self.status
                .get(slug)
                .copied()
                .unwrap_or(ClassStatus::NotTried),
        )
    }

    /// The reason recorded for a ruled-out class, if any.
    pub fn ruled_out_reason(&self, slug: &str) -> Option<&str> {
        self.ruled_out_reasons.get(slug).map(String::as_str)
    }

    /// Classes with no test recorded — the report's named gaps.
    pub fn not_tried(&self) -> Vec<&ChecklistClass> {
        self.classes
            .iter()
            .filter(|class| self.status(&class.slug) == Some(ClassStatus::NotTried))
            .collect()
    }

    /// The next class the hunt should prefer: the first not-tried
    /// class in checklist order. The checklist is ordered so that
    /// high-yield classes come first, which makes "prefer untried"
    /// a concrete choice rather than a slogan.
    pub fn next_untried(&self) -> Option<&ChecklistClass> {
        self.not_tried().into_iter().next()
    }

    /// Render the ledger as a report section. Not-tried classes are
    /// listed **by name** — a count alone would let a reader believe
    /// the gaps are minor without seeing which classes they are.
    pub fn render_markdown(&self) -> String {
        let mut md = String::from("## Coverage checklist (class accounting)\n\n");
        let by_status = |want: ClassStatus| {
            self.classes
                .iter()
                .filter(|class| self.status(&class.slug) == Some(want))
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
}
