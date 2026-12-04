//! Program and scope intelligence for the bug bounty engine.
//!
//! The Sony session's scope failure was conceptual, not technical: broad
//! ownership language was read as authorization to test every discovered
//! hostname. Asset ownership, program scope, and authorization are three
//! different questions, and this module keeps them separate.
//!
//! A [`BountyProgram`] is the target-agnostic model of one program —
//! name, platform, scope rules, accepted vulnerability classes, testing
//! restrictions, and disclosure/submission requirements — loaded from
//! data (`program.json` in the run directory) at run time. No
//! organization, domain, or target is hardcoded anywhere in the engine:
//! platform differences live in the [`PlatformAdapter`] table below,
//! which describes *how a platform's reports are identified and
//! submitted*, never *which organization is being tested*.
//!
//! Every scope evaluation the workflow performs can be recorded in a
//! [`ScopeDecisionLog`] persisted next to the run state, so "was this
//! target in scope, and which rule decided it?" is answerable after the
//! fact instead of being reconstructed from memory.

use std::path::Path;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::alphacode_security_core::duplicate_risk::KnownReport;
use crate::alphacode_security_core::scope_gate::{ScopeDecision, ScopePolicy, decide};

/// A bug bounty platform. Platform-specific behavior is confined to
/// [`Platform::adapter`]; the research engine itself is platform-blind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    /// HackerOne.
    HackerOne,
    /// Bugcrowd.
    Bugcrowd,
    /// Intigriti.
    Intigriti,
    /// YesWeHack.
    YesWeHack,
    /// A self-hosted or otherwise unlisted program.
    Custom(String),
}

impl Platform {
    /// Parse a platform label (`hackerone`, `bugcrowd`, `intigriti`,
    /// `yeswehack`, or anything else, which becomes `Custom`).
    pub fn parse(label: &str) -> Self {
        match label.trim().to_ascii_lowercase().as_str() {
            "hackerone" | "hacker_one" | "h1" => Self::HackerOne,
            "bugcrowd" => Self::Bugcrowd,
            "intigriti" => Self::Intigriti,
            "yeswehack" | "yes_we_hack" | "ywh" => Self::YesWeHack,
            other => Self::Custom(other.to_string()),
        }
    }

    /// Stable label for this platform.
    pub fn label(&self) -> String {
        match self {
            Self::HackerOne => "hackerone".to_string(),
            Self::Bugcrowd => "bugcrowd".to_string(),
            Self::Intigriti => "intigriti".to_string(),
            Self::YesWeHack => "yeswehack".to_string(),
            Self::Custom(name) => name.clone(),
        }
    }

    /// The adapter describing this platform's submission surface.
    pub fn adapter(&self) -> PlatformAdapter {
        match self {
            Self::HackerOne => PlatformAdapter {
                report_id_kind: ReportIdKind::Numeric,
                report_id_hint: "the numeric id in the report URL (e.g. 1234567)",
            },
            Self::Bugcrowd => PlatformAdapter {
                report_id_kind: ReportIdKind::Alphanumeric,
                report_id_hint: "the submission identifier shown on the submission page",
            },
            Self::Intigriti => PlatformAdapter {
                report_id_kind: ReportIdKind::Numeric,
                report_id_hint: "the numeric submission id in the researcher's inbox",
            },
            Self::YesWeHack => PlatformAdapter {
                report_id_kind: ReportIdKind::Numeric,
                report_id_hint: "the numeric report id in the report URL",
            },
            Self::Custom(_) => PlatformAdapter {
                report_id_kind: ReportIdKind::AnyNonEmpty,
                report_id_hint: "the identifier the program confirms on submission",
            },
        }
    }
}

/// The shape a platform's report identifiers take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportIdKind {
    /// Digits only (an optional leading `#` is accepted and stripped).
    Numeric,
    /// Letters, digits, `-` and `_` (UUIDs and slugs qualify).
    Alphanumeric,
    /// Any non-empty identifier.
    AnyNonEmpty,
}

/// Platform-specific submission facts. Data, not logic: the engine asks
/// the adapter how to recognize a report id and never branches on the
/// platform itself.
#[derive(Clone, Debug)]
pub struct PlatformAdapter {
    /// Shape of the platform's report identifiers.
    pub report_id_kind: ReportIdKind,
    /// Human guidance for finding the id after submission.
    pub report_id_hint: &'static str,
}

impl PlatformAdapter {
    /// Verify a claimed report id has the shape this platform issues.
    ///
    /// Verification is deliberately structural: the id must exist and be
    /// well-formed for the platform. A well-formed id recorded from the
    /// platform's own confirmation is the transaction manager's proof of
    /// submission; an empty or malformed one is not.
    pub fn verify_report_id(&self, raw: &str) -> Result<String, String> {
        let id = raw.trim().trim_start_matches('#').trim();
        if id.is_empty() {
            return Err("report id is empty".to_string());
        }
        let ok = match self.report_id_kind {
            ReportIdKind::Numeric => id.bytes().all(|b| b.is_ascii_digit()),
            ReportIdKind::Alphanumeric => id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            ReportIdKind::AnyNonEmpty => !id.chars().any(char::is_whitespace),
        };
        if ok {
            Ok(id.to_string())
        } else {
            Err(format!(
                "report id '{raw}' does not match this platform's identifier shape ({})",
                self.report_id_hint
            ))
        }
    }
}

/// One bug bounty program, loaded dynamically from data.
///
/// Every field comes from the program's own published scope and policy —
/// the engine contributes no targets, no domains, and no assumptions
/// about what an organization owns.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BountyProgram {
    /// Program name, in the program's own words.
    pub name: String,
    /// Platform the program runs on.
    pub platform: Platform,
    /// Scope rules (in-scope patterns, exclusions, pacing) evaluated by
    /// [`crate::alphacode_security_core::scope_gate`].
    pub scope: ScopePolicy,
    /// Vulnerability classes the program accepts. Empty means the
    /// program declares no class restriction.
    #[serde(default)]
    pub accepted_vuln_classes: Vec<String>,
    /// Free-text testing restrictions from the program brief (rate
    /// limits, prohibited techniques, test-account rules).
    #[serde(default)]
    pub testing_restrictions: Vec<String>,
    /// Disclosure requirements from the program brief.
    #[serde(default)]
    pub disclosure_requirements: Vec<String>,
    /// Submission requirements (required fields, evidence format).
    #[serde(default)]
    pub submission_requirements: Vec<String>,
    /// Reports already known to the program or the operator (disclosed
    /// reports, known issues, prior submissions) for duplicate pricing.
    #[serde(default)]
    pub known_reports: Vec<KnownReport>,
    /// Operator notes; never interpreted by the engine.
    #[serde(default)]
    pub notes: String,
}

/// File name of the program definition inside a run directory.
pub const PROGRAM_FILE: &str = "program.json";

impl BountyProgram {
    /// An empty program skeleton for one platform — the shape an operator
    /// fills in from a program brief. Contains no targets by design.
    pub fn template(platform: Platform) -> Self {
        Self {
            name: String::new(),
            platform,
            scope: ScopePolicy::default(),
            accepted_vuln_classes: Vec::new(),
            testing_restrictions: Vec::new(),
            disclosure_requirements: Vec::new(),
            submission_requirements: Vec::new(),
            known_reports: Vec::new(),
            notes: String::new(),
        }
    }

    /// Load a program from `program.json` in a run directory, when one
    /// was supplied. `Ok(None)` means the run proceeds target-derived
    /// (the historical behavior); a present-but-corrupt file is an error,
    /// because silently dropping a program's exclusions is the failure
    /// this module exists to prevent.
    pub fn load_from_dir(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(PROGRAM_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let bytes =
            std::fs::read(&path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
        let program: Self = serde_json::from_slice(&bytes)
            .map_err(|e| anyhow!("program file {} is corrupt: {e}", path.display()))?;
        Ok(Some(program))
    }

    /// Persist the program into a run directory.
    pub fn save_to_dir(&self, dir: &Path) -> Result<()> {
        let path = dir.join(PROGRAM_FILE);
        std::fs::write(&path, serde_json::to_vec_pretty(self)?)
            .map_err(|e| anyhow!("failed to write {}: {e}", path.display()))?;
        Ok(())
    }

    /// Evaluate one target against this program's scope rules.
    pub fn evaluate(&self, target: &str) -> ScopeDecision {
        decide(&self.scope, target)
    }

    /// Whether testing this target may proceed under this program.
    ///
    /// Fail-closed: only an explicit `Allowed` decision authorizes
    /// testing. `Pending` (no rule matched) means the program never named
    /// the target — uncertain targets are excluded until scope is
    /// clarified, per the post-session specification.
    pub fn testing_permitted(&self, target: &str) -> bool {
        matches!(self.evaluate(target), ScopeDecision::Allowed { .. })
    }

    /// Whether the program accepts this vulnerability class. Class
    /// comparison follows the duplicate-risk module's convention: equal,
    /// or one extends the other at an underscore boundary.
    pub fn class_accepted(&self, class: &str) -> bool {
        if self.accepted_vuln_classes.is_empty() && self.scope.excluded_vuln_classes.is_empty() {
            return true;
        }
        let norm = |c: &str| c.to_lowercase().replace('-', "_");
        let class = norm(class);
        let same = |a: &str, b: &str| {
            a == b
                || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('_'))
                || b.strip_prefix(a).is_some_and(|rest| rest.starts_with('_'))
        };
        if self
            .scope
            .excluded_vuln_classes
            .iter()
            .any(|ex| same(&norm(ex), &class))
        {
            return false;
        }
        if self.accepted_vuln_classes.is_empty() {
            return true;
        }
        self.accepted_vuln_classes
            .iter()
            .any(|accepted| same(&norm(accepted), &class))
    }
}

// --- scope decision log ----------------------------------------------------------

/// One recorded scope decision.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopeDecisionRecord {
    /// The target (host or URL) that was evaluated.
    pub target: String,
    /// `allowed`, `denied`, or `pending` (unmatched).
    pub decision: String,
    /// The in-scope rule that matched, when allowed.
    pub matched_rule: Option<String>,
    /// The reason, when denied.
    pub reason: Option<String>,
    /// Program that decided it.
    pub program: String,
    /// RFC 3339 timestamp.
    pub decided_at: String,
}

/// The persisted log of scope decisions for one run.
///
/// Decisions are deduplicated by target: re-evaluating the same host
/// re-confirms the same rule, and the log's job is to answer "which rule
/// decided this target", not to count evaluations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScopeDecisionLog {
    /// One record per distinct target, in first-decision order.
    pub records: Vec<ScopeDecisionRecord>,
}

impl ScopeDecisionLog {
    /// Log file name inside a run directory.
    pub const FILE_NAME: &'static str = "scope-decisions.json";

    /// Record the decision for one target under one program. Returns
    /// `true` when a new record was added.
    pub fn record(
        &mut self,
        program: &BountyProgram,
        target: &str,
        decision: &ScopeDecision,
    ) -> bool {
        self.record_for_policy(&program.name, target, decision)
    }

    /// Record a decision under an explicit program or target-derived policy.
    pub fn record_for_policy(
        &mut self,
        policy_name: &str,
        target: &str,
        decision: &ScopeDecision,
    ) -> bool {
        if self.records.iter().any(|r| r.target == target) {
            return false;
        }
        let (decision, matched_rule, reason) = match decision {
            ScopeDecision::Allowed { matched } => ("allowed", Some(matched.clone()), None),
            ScopeDecision::Denied { reason } => ("denied", None, Some(reason.clone())),
            ScopeDecision::Pending => ("pending", None, None),
        };
        self.records.push(ScopeDecisionRecord {
            target: target.to_string(),
            decision: decision.to_string(),
            matched_rule,
            reason,
            program: policy_name.to_string(),
            decided_at: chrono::Utc::now().to_rfc3339(),
        });
        true
    }

    /// Persist the log into a run directory.
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(Self::FILE_NAME);
        let tmp = dir.join(format!(".{}.tmp", Self::FILE_NAME));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .map_err(|e| anyhow!("failed to write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .map_err(|e| anyhow!("failed to replace {}: {e}", path.display()))?;
        Ok(())
    }

    /// Load a previously persisted log; missing file means empty.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(Self::FILE_NAME);
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes =
            std::fs::read(&path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| anyhow!("scope decision log is corrupt: {e}"))
    }

    /// Count of recorded decisions with the given outcome.
    pub fn count(&self, decision: &str) -> usize {
        self.records
            .iter()
            .filter(|r| r.decision == decision)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> BountyProgram {
        let mut p = BountyProgram::template(Platform::HackerOne);
        p.name = "Example Program".into();
        p.scope = ScopePolicy::from_lists(
            &["*.example.test".to_string(), "api.example.test".to_string()],
            &["status.example.test".to_string()],
            true,
            &["dos".to_string()],
            2,
            4,
        );
        p.accepted_vuln_classes = vec!["idor".into(), "xss".into()];
        p
    }

    #[test]
    fn scope_decisions_are_fail_closed_and_recorded() {
        let p = program();
        assert!(p.testing_permitted("https://app.example.test/login"));
        assert!(p.testing_permitted("api.example.test"));
        // Explicit exclusion wins over the wildcard.
        assert!(!p.testing_permitted("status.example.test"));
        // Unmatched targets are excluded until clarified — ownership of a
        // lookalike domain is not authorization.
        assert!(!p.testing_permitted("example.test.evil.test"));
        assert!(!p.testing_permitted("unrelated.test"));

        let mut log = ScopeDecisionLog::default();
        assert!(log.record(&p, "app.example.test", &p.evaluate("app.example.test")));
        assert!(log.record(
            &p,
            "status.example.test",
            &p.evaluate("status.example.test")
        ));
        assert!(!log.record(&p, "app.example.test", &p.evaluate("app.example.test")));
        assert_eq!(log.count("allowed"), 1);
        assert_eq!(log.count("denied"), 1);
        assert_eq!(
            log.records[0].matched_rule.as_deref(),
            Some("*.example.test")
        );
    }

    #[test]
    fn class_acceptance_honours_program_lists() {
        let p = program();
        assert!(p.class_accepted("idor"));
        assert!(p.class_accepted("IDOR_BOLA"));
        assert!(p.class_accepted("xss_stored"));
        assert!(!p.class_accepted("sqli"));
        // Excluded classes lose even when broadly accepted elsewhere.
        assert!(!p.class_accepted("dos"));
        let open = BountyProgram::template(Platform::Custom("internal".into()));
        assert!(open.class_accepted("anything_at_all"));
    }

    #[test]
    fn platform_adapters_verify_report_id_shapes() {
        let h1 = Platform::HackerOne.adapter();
        assert_eq!(h1.verify_report_id("#1234567").unwrap(), "1234567");
        assert!(h1.verify_report_id("").is_err());
        assert!(h1.verify_report_id("abc-def").is_err());
        let bc = Platform::Bugcrowd.adapter();
        assert!(bc.verify_report_id("a1b2c3-d4e5").is_ok());
        assert!(bc.verify_report_id("has space").is_err());
        let custom = Platform::Custom("internal".into()).adapter();
        assert!(custom.verify_report_id("CASE-42").is_ok());
        assert_eq!(Platform::parse("HackerOne"), Platform::HackerOne);
        assert_eq!(Platform::parse("yes_we_hack"), Platform::YesWeHack);
        assert!(matches!(Platform::parse("acme-corp"), Platform::Custom(_)));
    }

    #[test]
    fn program_round_trips_and_a_missing_program_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(BountyProgram::load_from_dir(dir.path()).unwrap().is_none());
        let p = program();
        p.save_to_dir(dir.path()).unwrap();
        let loaded = BountyProgram::load_from_dir(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.name, "Example Program");
        assert_eq!(loaded.platform, Platform::HackerOne);
        assert!(loaded.testing_permitted("app.example.test"));
    }

    #[test]
    fn a_corrupt_program_file_is_an_error_not_a_silent_drop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PROGRAM_FILE), b"{not json").unwrap();
        assert!(BountyProgram::load_from_dir(dir.path()).is_err());
    }

    #[test]
    fn no_organization_is_baked_into_templates() {
        // Templates carry structure only: empty name, empty scope.
        let p = BountyProgram::template(Platform::Intigriti);
        assert!(p.name.is_empty());
        assert!(p.scope.in_scope.is_empty());
        assert!(p.known_reports.is_empty());
    }
}
