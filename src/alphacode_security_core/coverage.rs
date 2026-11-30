use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Tracks what has been tested and what remains uncovered.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CoverageTracker {
    /// Test results keyed by (endpoint, method, vuln_class).
    pub test_results: HashMap<String, TestRecord>,
    /// Earlier positive observations awaiting a completed retest. An error or
    /// skip cannot refute evidence, even though the latest attempt is uncovered.
    #[serde(default)]
    pub retained_signals: HashMap<String, TestRecord>,
    /// Endpoint coverage: which endpoints have been tested for which vuln classes.
    pub endpoint_coverage: HashMap<String, EndpointCoverage>,
    /// Technology coverage: which tech-specific attack classes have been attempted.
    pub tech_coverage: HashMap<String, TechCoverage>,
    /// Overall statistics.
    pub stats: CoverageStats,
    /// Index from endpoint to the storage keys of its test results.
    /// `record_test` used to rescan EVERY recorded test (twice) on every
    /// insert to rebuild one endpoint's coverage — O(N^2) over a hunt.
    /// With this index a rebuild touches only the endpoint's own tests.
    /// Rebuilt lazily if a tracker is deserialized from state written
    /// before the index existed.
    #[serde(default)]
    pub endpoint_keys: HashMap<String, HashSet<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestRecord {
    pub endpoint: String,
    pub method: String,
    pub vuln_class: String,
    pub result: TestResult,
    pub confidence: f64,
    pub agent: Option<String>,
    /// The controlled identity the test ran as (Doctrine A12: coverage is
    /// per-actor). `None` is the legacy/anonymous actor: it counts as
    /// coverage, but it can never satisfy a cross-actor (BOLA/BFLA/tenant)
    /// cell, because we do not know whose eyes it tested through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    pub skill_used: Option<String>,
    pub timestamp: String,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestResult {
    NotTested,
    NoVulnerability,
    PotentialVulnerability,
    ConfirmedVulnerability,
    Error,
    Skipped,
}

impl TestResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotTested => "not_tested",
            Self::NoVulnerability => "no_vulnerability",
            Self::PotentialVulnerability => "potential_vulnerability",
            Self::ConfirmedVulnerability => "confirmed_vulnerability",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }

    pub fn is_positive(&self) -> bool {
        matches!(
            self,
            Self::PotentialVulnerability | Self::ConfirmedVulnerability
        )
    }

    /// The target was actually exercised and produced an interpretable result.
    /// This says nothing about other actors, fixtures, or target revisions.
    pub fn is_completed(&self) -> bool {
        matches!(
            self,
            Self::NoVulnerability | Self::PotentialVulnerability | Self::ConfirmedVulnerability
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointCoverage {
    pub endpoint: String,
    pub methods_tested: HashSet<String>,
    pub vuln_classes_tested: HashSet<String>,
    pub vuln_classes_with_signal: HashSet<String>,
    /// Distinct named actors that completed at least one test here.
    #[serde(default)]
    pub actors_tested: HashSet<String>,
    /// Vuln classes completed by at least two distinct named actors —
    /// the only classes that count as cross-actor coverage.
    #[serde(default)]
    pub cross_actor_classes: HashSet<String>,
    pub highest_severity: Option<String>,
    pub last_tested: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TechCoverage {
    pub technology: String,
    pub attack_classes_attempted: Vec<String>,
    pub attack_classes_remaining: Vec<String>,
    pub relevant_cves_checked: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CoverageStats {
    pub total_endpoints_discovered: usize,
    pub endpoints_tested: usize,
    pub total_vuln_classes: usize,
    pub vuln_classes_tested: usize,
    pub total_tests_run: usize,
    pub confirmed_findings: usize,
    pub potential_findings: usize,
    pub errors: usize,
}

impl CoverageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Storage key for a test. Records without an actor keep the legacy
    /// `endpoint:method:class` shape so state written by older builds
    /// still resolves; actor-scoped records append the actor.
    fn key_for(endpoint: &str, method: &str, vuln_class: &str, actor: Option<&str>) -> String {
        match actor {
            Some(actor) if !actor.is_empty() => {
                format!("{endpoint}:{method}:{vuln_class}:actor:{actor}")
            }
            _ => format!("{endpoint}:{method}:{vuln_class}"),
        }
    }

    /// Record that an attack class was attempted against a technology.
    ///
    /// `TechCoverage` existed as a struct but had no writer anywhere in
    /// the codebase — the map was structurally always empty, so any
    /// tech-specific coverage claim in a report was fiction. The caller
    /// supplies the class universe so `attack_classes_remaining` is
    /// computed against the same planned graph as the rest of the
    /// dashboard.
    pub fn record_tech_attempt(&mut self, technology: &str, class: &str, universe: &[String]) {
        let entry = self
            .tech_coverage
            .entry(technology.to_string())
            .or_insert_with(|| TechCoverage {
                technology: technology.to_string(),
                attack_classes_attempted: Vec::new(),
                attack_classes_remaining: universe.to_vec(),
                relevant_cves_checked: Vec::new(),
            });
        if !entry.attack_classes_attempted.iter().any(|c| c == class) {
            entry.attack_classes_attempted.push(class.to_string());
            entry.attack_classes_attempted.sort();
        }
        entry.attack_classes_remaining = universe
            .iter()
            .filter(|c| !entry.attack_classes_attempted.contains(c))
            .cloned()
            .collect();
    }

    /// Rebuild `endpoint_keys` from `test_results` (post-deserialize heal).
    fn rebuild_endpoint_keys(&mut self) {
        self.endpoint_keys.clear();
        for (key, record) in &self.test_results {
            self.endpoint_keys
                .entry(record.endpoint.clone())
                .or_default()
                .insert(key.clone());
        }
    }

    /// Record a test result.
    pub fn record_test(&mut self, record: TestRecord) {
        if self.endpoint_keys.is_empty() && !self.test_results.is_empty() {
            self.rebuild_endpoint_keys();
        }
        let key = Self::key_for(
            &record.endpoint,
            &record.method,
            &record.vuln_class,
            record.actor.as_deref(),
        );
        let previous = self.test_results.insert(key.clone(), record.clone());
        self.endpoint_keys
            .entry(record.endpoint.clone())
            .or_default()
            .insert(key.clone());
        if record.result.is_completed() {
            self.retained_signals.remove(&key);
        } else if let Some(prior) = previous.as_ref().filter(|r| r.result.is_positive()) {
            self.retained_signals.insert(key, prior.clone());
        }

        // Attempt counters describe the latest retained result for each test.
        if let Some(prev) = previous {
            if prev.result == TestResult::Error {
                self.stats.errors = self.stats.errors.saturating_sub(1);
            }
        } else {
            self.stats.total_tests_run += 1;
        }

        let endpoint = &record.endpoint;
        let ep_cov = self
            .endpoint_coverage
            .entry(endpoint.clone())
            .or_insert_with(|| EndpointCoverage {
                endpoint: endpoint.clone(),
                methods_tested: HashSet::new(),
                vuln_classes_tested: HashSet::new(),
                vuln_classes_with_signal: HashSet::new(),
                actors_tested: HashSet::new(),
                cross_actor_classes: HashSet::new(),
                highest_severity: None,
                last_tested: None,
            });
        // Rebuild from current results for THIS endpoint. A sibling method's
        // signal survives a negative retest; another endpoint's signal cannot
        // keep a refuted candidate alive here. Errors/skips remain coverage gaps.
        ep_cov.methods_tested.clear();
        ep_cov.vuln_classes_tested.clear();
        ep_cov.vuln_classes_with_signal.clear();
        ep_cov.actors_tested.clear();
        ep_cov.cross_actor_classes.clear();
        ep_cov.last_tested = None;
        // Per-class actor sets for THIS endpoint, rebuilt alongside the
        // other sets: a class is cross-actor covered only when two or
        // more distinct named actors completed it here.
        let mut class_actors: HashMap<String, HashSet<String>> = HashMap::new();
        let endpoint_key_list: Vec<String> = self
            .endpoint_keys
            .get(endpoint)
            .map(|keys| keys.iter().cloned().collect())
            .unwrap_or_default();
        for retained in endpoint_key_list
            .iter()
            .filter_map(|k| self.test_results.get(k))
        {
            if retained.result.is_completed() {
                ep_cov.methods_tested.insert(retained.method.clone());
                ep_cov
                    .vuln_classes_tested
                    .insert(retained.vuln_class.clone());
                if ep_cov
                    .last_tested
                    .as_ref()
                    .is_none_or(|last| retained.timestamp > *last)
                {
                    ep_cov.last_tested = Some(retained.timestamp.clone());
                }
            }
            if retained.result.is_positive() {
                ep_cov
                    .vuln_classes_with_signal
                    .insert(retained.vuln_class.clone());
            }
            if retained.result.is_completed()
                && let Some(actor) = retained.actor.as_ref().filter(|a| !a.is_empty())
            {
                ep_cov.actors_tested.insert(actor.clone());
                class_actors
                    .entry(retained.vuln_class.to_lowercase())
                    .or_default()
                    .insert(actor.clone());
            }
        }
        ep_cov.cross_actor_classes = class_actors
            .into_iter()
            .filter(|(_, actors)| actors.len() >= 2)
            .map(|(class, _)| class)
            .collect();

        for retained in endpoint_key_list
            .iter()
            .filter_map(|k| self.retained_signals.get(k))
        {
            ep_cov
                .vuln_classes_with_signal
                .insert(retained.vuln_class.clone());
        }

        // Update stats
        if record.result == TestResult::Error {
            self.stats.errors += 1;
        }
        self.stats.confirmed_findings = 0;
        self.stats.potential_findings = 0;
        for signal in self
            .test_results
            .values()
            .chain(self.retained_signals.values())
        {
            match signal.result {
                TestResult::ConfirmedVulnerability => self.stats.confirmed_findings += 1,
                TestResult::PotentialVulnerability => self.stats.potential_findings += 1,
                _ => {}
            }
        }
        self.stats.endpoints_tested = self
            .endpoint_coverage
            .values()
            .filter(|c| !c.methods_tested.is_empty())
            .count();
        self.stats.vuln_classes_tested = self
            .test_results
            .values()
            .filter(|r| r.result.is_completed())
            .map(|r| r.vuln_class.to_lowercase())
            .collect::<HashSet<_>>()
            .len();
    }

    /// Whether a specific test produced an interpretable result. Failed,
    /// skipped and merely planned work must remain eligible for investigation.
    pub fn has_tested(&self, endpoint: &str, method: &str, vuln_class: &str) -> bool {
        let key = Self::key_for(endpoint, method, vuln_class, None);
        if self
            .test_results
            .get(&key)
            .is_some_and(|r| r.result.is_completed())
        {
            return true;
        }
        // Actor-scoped records live under an `:actor:<name>` key suffix,
        // so the actor-less probe missed every per-actor test — the
        // Doctrine-A12 records the orchestrator writes reported as
        // "not tested". A test completed as any actor tested the cell.
        self.test_results.values().any(|r| {
            r.endpoint == endpoint
                && r.method == method
                && r.vuln_class.eq_ignore_ascii_case(vuln_class)
                && r.result.is_completed()
        })
    }

    /// Whether a specific named actor completed this test. Authorization
    /// classes (BOLA/BFLA/tenant) are only covered when this is true for
    /// at least two distinct actors on the same endpoint+class.
    pub fn has_tested_as(
        &self,
        endpoint: &str,
        method: &str,
        vuln_class: &str,
        actor: &str,
    ) -> bool {
        let key = Self::key_for(endpoint, method, vuln_class, Some(actor));
        self.test_results
            .get(&key)
            .is_some_and(|r| r.result.is_completed())
    }

    /// Endpoints where an authorization-sensitive class was completed but
    /// never cross-actor: tested only through one identity's eyes, which
    /// for BOLA/BFLA/tenant classes means not tested at all (Doctrine A12).
    pub fn single_actor_authz_gaps(&self) -> Vec<String> {
        const AUTHZ_MARKERS: &[&str] = &[
            "idor",
            "bola",
            "bfla",
            "tenant",
            "privilege",
            "access_control",
            "authorization",
        ];
        let mut gaps: Vec<String> = self
            .endpoint_coverage
            .values()
            .filter(|cov| {
                cov.vuln_classes_tested.iter().any(|class| {
                    let lower = class.to_lowercase();
                    AUTHZ_MARKERS.iter().any(|m| lower.contains(m))
                        && !cov.cross_actor_classes.contains(&lower)
                })
            })
            .map(|cov| cov.endpoint.clone())
            .collect();
        gaps.sort();
        gaps.dedup();
        gaps
    }

    /// Get all endpoints with confirmed vulnerabilities.
    pub fn confirmed_vulns(&self) -> Vec<&TestRecord> {
        self.test_results
            .values()
            .chain(self.retained_signals.values())
            .filter(|r| r.result == TestResult::ConfirmedVulnerability)
            .collect()
    }

    /// Get all endpoints with potential vulnerabilities.
    pub fn potential_vulns(&self) -> Vec<&TestRecord> {
        self.test_results
            .values()
            .chain(self.retained_signals.values())
            .filter(|r| r.result == TestResult::PotentialVulnerability)
            .collect()
    }

    /// Get endpoints that have produced signal (candidates for deeper testing).
    pub fn shallow_coverage(&self) -> Vec<&EndpointCoverage> {
        self.endpoint_coverage
            .values()
            .filter(|c| !c.vuln_classes_with_signal.is_empty())
            .collect()
    }

    /// Classes with no completed test anywhere. This is not per-endpoint or
    /// per-actor coverage and must not be interpreted as exhaustive assessment.
    pub fn untested_vuln_classes(&self, all_classes: &[String]) -> Vec<String> {
        let tested: HashSet<String> = self
            .test_results
            .values()
            .filter(|r| r.result.is_completed())
            .map(|r| r.vuln_class.to_lowercase())
            .collect();
        all_classes
            .iter()
            .filter(|c| !tested.contains(&c.to_lowercase()))
            .cloned()
            .collect()
    }

    /// Endpoints with unresolved signals, regardless of how many classes have
    /// already been tested. Test count cannot dismiss a live candidate.
    pub fn high_value_endpoints(&self) -> Vec<&EndpointCoverage> {
        self.endpoint_coverage
            .values()
            .filter(|c| !c.vuln_classes_with_signal.is_empty())
            .collect()
    }

    /// Update discovered endpoint count.
    pub fn set_discovered_endpoints(&mut self, count: usize) {
        self.stats.total_endpoints_discovered = count;
    }

    /// Update available vuln class count.
    pub fn set_vuln_classes(&mut self, count: usize) {
        self.stats.total_vuln_classes = count;
    }
}

/// A read-only snapshot of coverage, surfaced to the operator so that
/// "untested" is never conflated with "secure".
///
/// The tracker records *attempted* work. A surface that was never reached is
/// `NotTested` here, which is a coverage gap — not a clean bill of health.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageDashboard {
    pub stats: CoverageStats,
    /// Endpoints with at least one completed test, sorted by last activity.
    pub tested_endpoints: Vec<EndpointCoverage>,
    /// Endpoints that produced a signal but have unresolved candidates.
    pub signal_endpoints: Vec<EndpointCoverage>,
    /// Vuln classes with no completed test anywhere in the run.
    pub untested_classes: Vec<String>,
    /// Vuln classes that have been tested and produced no signal.
    pub refuted_classes: Vec<String>,
    /// Tests that errored or were skipped and remain eligible for retry.
    pub incomplete_tests: Vec<TestRecord>,
    /// Endpoints with authorization-class coverage from only one actor —
    /// a coverage gap, not coverage (Doctrine A12).
    #[serde(default)]
    pub single_actor_authz_endpoints: Vec<String>,
}

impl CoverageDashboard {
    /// Build the dashboard from the current tracker state.
    pub fn from_tracker(tracker: &CoverageTracker, all_classes: &[String]) -> Self {
        let mut tested: Vec<&EndpointCoverage> = tracker
            .endpoint_coverage
            .values()
            .filter(|c| !c.methods_tested.is_empty())
            .collect();
        tested.sort_by(|a, b| {
            b.last_tested
                .cmp(&a.last_tested)
                .then_with(|| a.endpoint.cmp(&b.endpoint))
        });

        let signal: Vec<&EndpointCoverage> = tracker
            .endpoint_coverage
            .values()
            .filter(|c| !c.vuln_classes_with_signal.is_empty())
            .collect();

        let tested_classes: HashSet<String> = tracker
            .test_results
            .values()
            .filter(|r| r.result.is_completed())
            .map(|r| r.vuln_class.to_lowercase())
            .collect();

        // Compare signal membership case-insensitively. `tested_classes` is
        // lowercased, while `vuln_classes_with_signal` keeps each recorded
        // class verbatim, so the direct `contains` below missed any class
        // recorded with an uppercase letter (`"IDOR"`, `"SSRF"`). A class that
        // *did* produce a signal was then also listed as refuted — the one
        // direction that matters, because "refuted" reads as "tested and clean".
        let signal_classes: HashSet<String> = tracker
            .endpoint_coverage
            .values()
            .flat_map(|c| c.vuln_classes_with_signal.iter())
            .map(|class| class.to_lowercase())
            .collect();

        let refuted: Vec<String> = tested_classes
            .iter()
            .filter(|class| !signal_classes.contains(*class))
            .cloned()
            .collect();

        let incomplete: Vec<TestRecord> = tracker
            .test_results
            .values()
            .filter(|r| {
                matches!(
                    r.result,
                    TestResult::Error | TestResult::Skipped | TestResult::NotTested
                )
            })
            .cloned()
            .collect();

        CoverageDashboard {
            stats: tracker.stats.clone(),
            tested_endpoints: tested.into_iter().cloned().collect(),
            signal_endpoints: signal.into_iter().cloned().collect(),
            untested_classes: tracker.untested_vuln_classes(all_classes),
            refuted_classes: refuted,
            incomplete_tests: incomplete,
            single_actor_authz_endpoints: tracker.single_actor_authz_gaps(),
        }
    }

    /// Coverage completeness as a percentage of discovered endpoints that have
    /// at least one completed test. This is *attempt* coverage, not proof that
    /// the surface is secure.
    pub fn endpoint_coverage_pct(&self) -> f64 {
        // The denominator must cover the numerator: with more tested
        // than discovered (tests recorded before discovery caught up)
        // this reported percentages above 100.
        let total = self
            .stats
            .total_endpoints_discovered
            .max(self.stats.endpoints_tested)
            .max(1);
        ((self.stats.endpoints_tested as f64 / total as f64) * 100.0).min(100.0)
    }

    /// True when every discovered endpoint has been tested and no test is
    /// left in an incomplete state. Absence here means "not yet exercised",
    /// never "verified clean".
    pub fn is_exhaustive(&self) -> bool {
        self.stats.total_endpoints_discovered > 0
            && self.stats.endpoints_tested >= self.stats.total_endpoints_discovered
            && self.incomplete_tests.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(endpoint: &str, method: &str, class: &str, result: TestResult) -> TestRecord {
        TestRecord {
            actor: None,
            endpoint: endpoint.into(),
            method: method.into(),
            vuln_class: class.into(),
            result,
            confidence: 0.8,
            agent: None,
            skill_used: None,
            timestamp: "2026-11-04T10:00:00Z".into(),
            notes: None,
        }
    }

    #[test]
    fn failed_and_skipped_work_remains_uncovered() {
        for result in [
            TestResult::Error,
            TestResult::Skipped,
            TestResult::NotTested,
        ] {
            let mut tracker = CoverageTracker::new();
            tracker.record_test(record("/api", "GET", "idor", result));
            assert!(!tracker.has_tested("/api", "GET", "idor"));
            assert_eq!(tracker.stats.endpoints_tested, 0);
            assert_eq!(tracker.stats.vuln_classes_tested, 0);
            assert_eq!(
                tracker.untested_vuln_classes(&["idor".into()]),
                vec!["idor"]
            );
            tracker.set_discovered_endpoints(10);
            assert_eq!(tracker.stats.endpoints_tested, 0);
            tracker.record_test(record("/api", "GET", "idor", TestResult::NoVulnerability));
            assert!(tracker.has_tested("/api", "GET", "idor"));
            assert_eq!(tracker.stats.endpoints_tested, 1);
            assert_eq!(tracker.stats.errors, 0);
        }
    }

    #[test]
    fn signals_are_local_and_survive_sibling_method_retests() {
        let mut tracker = CoverageTracker::new();
        tracker.record_test(record(
            "/a",
            "GET",
            "idor",
            TestResult::PotentialVulnerability,
        ));
        tracker.record_test(record(
            "/b",
            "GET",
            "idor",
            TestResult::PotentialVulnerability,
        ));
        tracker.record_test(record(
            "/a",
            "POST",
            "idor",
            TestResult::ConfirmedVulnerability,
        ));
        tracker.record_test(record("/a", "GET", "idor", TestResult::NoVulnerability));
        assert!(
            tracker.endpoint_coverage["/a"]
                .vuln_classes_with_signal
                .contains("idor")
        );
        tracker.record_test(record("/a", "POST", "idor", TestResult::NoVulnerability));
        assert!(
            tracker.endpoint_coverage["/a"]
                .vuln_classes_with_signal
                .is_empty()
        );
        assert!(
            tracker.endpoint_coverage["/b"]
                .vuln_classes_with_signal
                .contains("idor")
        );
        assert_eq!(tracker.stats.confirmed_findings, 0);
        assert_eq!(tracker.stats.potential_findings, 1);
    }

    #[test]
    fn broad_testing_does_not_discard_live_signal() {
        let mut tracker = CoverageTracker::new();
        for class in ["idor", "xss", "sqli", "ssrf", "csrf", "ssti"] {
            tracker.record_test(record(
                "/api",
                "GET",
                class,
                TestResult::PotentialVulnerability,
            ));
        }
        assert_eq!(tracker.high_value_endpoints().len(), 1);
        tracker.record_test(record("/api", "GET", "idor", TestResult::Error));
        assert!(!tracker.has_tested("/api", "GET", "idor"));
        assert_eq!(tracker.stats.errors, 1);
        assert!(
            !tracker.endpoint_coverage["/api"]
                .vuln_classes_tested
                .contains("idor")
        );
        assert_eq!(tracker.potential_vulns().len(), 6);
        assert!(
            tracker.endpoint_coverage["/api"]
                .vuln_classes_with_signal
                .contains("idor")
        );
        tracker.record_test(record("/api", "GET", "idor", TestResult::Skipped));
        assert_eq!(tracker.potential_vulns().len(), 6);
        let serialized = serde_json::to_string(&tracker).unwrap();
        let mut tracker: CoverageTracker = serde_json::from_str(&serialized).unwrap();
        assert_eq!(tracker.potential_vulns().len(), 6);
        tracker.record_test(record("/api", "GET", "idor", TestResult::NoVulnerability));
        assert_eq!(tracker.potential_vulns().len(), 5);
        assert!(
            !tracker.endpoint_coverage["/api"]
                .vuln_classes_with_signal
                .contains("idor")
        );
    }

    #[test]
    fn coverage_tracker_records_tests() {
        let mut tracker = CoverageTracker::new();
        tracker.record_test(TestRecord {
            endpoint: "/api/users".to_string(),
            method: "GET".to_string(),
            vuln_class: "idor".to_string(),
            result: TestResult::PotentialVulnerability,
            confidence: 0.6,
            agent: None,
            actor: None,
            skill_used: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
            notes: None,
        });
        assert!(tracker.has_tested("/api/users", "GET", "idor"));
        assert_eq!(tracker.potential_vulns().len(), 1);
    }

    #[test]
    fn coverage_tracks_endpoint_signal() {
        let mut tracker = CoverageTracker::new();
        tracker.record_test(TestRecord {
            endpoint: "/api/users".to_string(),
            method: "GET".to_string(),
            vuln_class: "idor".to_string(),
            result: TestResult::PotentialVulnerability,
            confidence: 0.6,
            agent: None,
            actor: None,
            skill_used: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
            notes: None,
        });
        let ep = tracker.endpoint_coverage.get("/api/users").unwrap();
        assert!(ep.vuln_classes_with_signal.contains("idor"));
    }

    #[test]
    fn untested_classes() {
        let mut tracker = CoverageTracker::new();
        tracker.record_test(TestRecord {
            endpoint: "/api".to_string(),
            method: "GET".to_string(),
            vuln_class: "xss".to_string(),
            result: TestResult::NoVulnerability,
            confidence: 0.8,
            agent: None,
            actor: None,
            skill_used: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
            notes: None,
        });
        let all = vec!["xss".to_string(), "sqli".to_string(), "ssrf".to_string()];
        let untested = tracker.untested_vuln_classes(&all);
        assert_eq!(untested, vec!["sqli".to_string(), "ssrf".to_string()]);
    }

    #[test]
    fn dashboard_separates_untested_from_refuted() {
        let mut tracker = CoverageTracker::new();
        tracker.set_discovered_endpoints(2);
        tracker.record_test(record("/a", "GET", "xss", TestResult::NoVulnerability));
        tracker.record_test(record("/b", "GET", "sqli", TestResult::Error));

        let dashboard = CoverageDashboard::from_tracker(
            &tracker,
            &["xss".to_string(), "sqli".to_string(), "ssrf".to_string()],
        );

        // `xss` was exercised and produced no signal: refuted, not untested.
        assert!(
            dashboard.refuted_classes.contains(&"xss".to_string()),
            "a completed negative test is refuted, not untested"
        );
        assert!(!dashboard.refuted_classes.contains(&"sqli".to_string()));
        // `sqli` errored and `ssrf` was never reached: both are gaps.
        assert!(
            dashboard.untested_classes.contains(&"sqli".to_string())
                && dashboard.untested_classes.contains(&"ssrf".to_string()),
            "an errored test and an unreached class are both untested"
        );
        assert_eq!(dashboard.incomplete_tests.len(), 1);
        assert_eq!(dashboard.incomplete_tests[0].vuln_class, "sqli");
        // One of two discovered endpoints was actually exercised.
        assert_eq!(dashboard.stats.endpoints_tested, 1);
        assert!((dashboard.endpoint_coverage_pct() - 50.0).abs() < f64::EPSILON);
        // Coverage is incomplete: an errored test remains.
        assert!(!dashboard.is_exhaustive());
    }

    /// A class with a signal must never also be reported as refuted, even when
    /// the recorded class name is not lowercase.
    ///
    /// `tested_classes` is lowercased but `vuln_classes_with_signal` keeps the
    /// name verbatim, so `"IDOR"` used to match no signal and the class appeared
    /// in *both* `signal_endpoints` and `refuted_classes`. "Refuted" reads as
    /// "tested and clean", which is the worst possible direction for that error
    /// on a hunt whose whole point is not to lose a live lead.
    #[test]
    fn a_signal_class_is_never_reported_as_refuted_regardless_of_case() {
        let mut tracker = CoverageTracker::new();
        tracker.set_discovered_endpoints(1);
        tracker.record_test(record(
            "/a",
            "GET",
            "IDOR",
            TestResult::PotentialVulnerability,
        ));

        let dashboard =
            CoverageDashboard::from_tracker(&tracker, &["IDOR".to_string(), "xss".to_string()]);

        assert!(
            !dashboard
                .refuted_classes
                .iter()
                .any(|c| c.eq_ignore_ascii_case("idor")),
            "a class that produced a signal must not be listed as refuted: {:?}",
            dashboard.refuted_classes
        );
        assert!(
            dashboard
                .signal_endpoints
                .iter()
                .any(|e| e.vuln_classes_with_signal.contains("IDOR")),
            "the signal must remain visible on the endpoint"
        );
    }

    #[test]
    fn dashboard_reports_exhaustive_when_everything_completed() {
        let mut tracker = CoverageTracker::new();
        tracker.set_discovered_endpoints(1);
        tracker.record_test(record("/a", "GET", "xss", TestResult::NoVulnerability));

        let dashboard = CoverageDashboard::from_tracker(&tracker, &["xss".to_string()]);
        assert!(dashboard.is_exhaustive());
        assert!(dashboard.untested_classes.is_empty());
        assert!(dashboard.refuted_classes.contains(&"xss".to_string()));
    }

    #[test]
    fn cross_actor_coverage_requires_two_named_actors() {
        let mut tracker = CoverageTracker::new();
        fn as_actor(tracker: &mut CoverageTracker, actor: &str) {
            let mut r = record("/api/orders/1", "GET", "idor", TestResult::NoVulnerability);
            r.actor = Some(actor.to_string());
            tracker.record_test(r);
        }
        as_actor(&mut tracker, "owner");
        // One actor: tested, but NOT cross-actor covered.
        assert!(tracker.has_tested_as("/api/orders/1", "GET", "idor", "owner"));
        assert!(!tracker.has_tested_as("/api/orders/1", "GET", "idor", "peer"));
        assert_eq!(
            tracker.single_actor_authz_gaps(),
            vec!["/api/orders/1".to_string()]
        );
        as_actor(&mut tracker, "peer");
        // Two distinct actors close the authorization gap.
        assert!(tracker.single_actor_authz_gaps().is_empty());
        let ep = tracker
            .endpoint_coverage
            .get("/api/orders/1")
            .expect("endpoint tracked");
        assert!(ep.cross_actor_classes.contains("idor"));
        assert_eq!(ep.actors_tested.len(), 2);
        // Dashboard surfaces the same distinction.
        let dash = CoverageDashboard::from_tracker(&tracker, &[]);
        assert!(dash.single_actor_authz_endpoints.is_empty());
    }

    #[test]
    fn anonymous_actor_never_satisfies_cross_actor() {
        let mut tracker = CoverageTracker::new();
        tracker.record_test(record("/a", "GET", "idor", TestResult::NoVulnerability));
        tracker.record_test(record("/a", "GET", "idor", TestResult::NoVulnerability));
        assert_eq!(tracker.single_actor_authz_gaps(), vec!["/a".to_string()]);
    }
}
