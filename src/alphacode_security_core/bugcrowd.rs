//! Bugcrowd-style P1–P5 priority classification.
//!
//! Priority is a function of *demonstrated* impact, exploitability, required
//! privileges, user interaction, scope and the program's published policy —
//! never of the vulnerability category alone and never of how interesting an
//! observation looked. Two hard rules are enforced before any scoring:
//!
//! 1. **Unconfirmed evidence is never P1–P4.** An observation, a strong lead,
//!    an inconclusive test, or a disproven claim receives [`BugcrowdPriority::P5`]
//!    with `confirmed_vulnerability == false`. A tentative
//!    [`PriorityAssessment::provisional_priority`] may be carried for triage
//!    context, but it is explicitly not a rating.
//! 2. **The program's policy wins.** Excluded classes are P5, class overrides
//!    replace the general rating, and a program priority cap clamps a more
//!    severe rating down to what the program accepts.
//!
//! The result is an internal assessment. It is not a claim about how the
//! platform will triage the report; the rationale states the demonstrated
//! impact it is based on so a human can check the reasoning.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::confidence::EvidenceConfidence;
use super::finding::Severity;

/// Bugcrowd-style priority. P1 is the most severe, P5 informational.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum BugcrowdPriority {
    P1,
    P2,
    P3,
    P4,
    P5,
}

impl BugcrowdPriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
            Self::P4 => "P4",
            Self::P5 => "P5",
        }
    }

    /// Ordinal rank, 1 (most severe) through 5 (informational).
    pub fn rank(&self) -> u8 {
        match self {
            Self::P1 => 1,
            Self::P2 => 2,
            Self::P3 => 3,
            Self::P4 => 4,
            Self::P5 => 5,
        }
    }

    /// One step less severe, floored at P4 so a confirmed limited-impact
    /// finding is never demoted to informational by a modifier.
    fn one_step_less_severe(&self) -> Self {
        match self {
            Self::P1 => Self::P2,
            Self::P2 => Self::P3,
            Self::P3 => Self::P4,
            Self::P4 | Self::P5 => Self::P4,
        }
    }

    /// Clamp to at least `floor` (i.e. never more severe than `floor`).
    fn at_least(&self, floor: Self) -> Self {
        if self.rank() < floor.rank() {
            floor
        } else {
            *self
        }
    }

    /// The general severity band the priority corresponds to.
    pub fn severity(&self) -> Severity {
        match self {
            Self::P1 => Severity::Critical,
            Self::P2 => Severity::High,
            Self::P3 => Severity::Medium,
            Self::P4 => Severity::Low,
            Self::P5 => Severity::Info,
        }
    }

    /// Whether a finding at this priority is a confirmed vulnerability.
    /// P5 is informational and never a confirmed count.
    pub fn is_confirmed_vulnerability(&self) -> bool {
        !matches!(self, Self::P5)
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::P1 => {
                "Critical — severe compromise, major unauthorized access, or catastrophic business/security impact"
            }
            Self::P2 => {
                "High — significant compromise of confidentiality, integrity, or availability"
            }
            Self::P3 => "Medium — meaningful but limited security impact",
            Self::P4 => "Low — limited security impact or difficult-to-exploit weakness",
            Self::P5 => "Informational — no demonstrated security impact",
        }
    }
}

/// Demonstrated impact on one security property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactLevel {
    None,
    Low,
    High,
}

/// Privileges an attacker must already hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegesRequired {
    None,
    Low,
    High,
}

/// Whether a victim must interact with the attack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserInteraction {
    None,
    Required,
}

/// How reliably the demonstrated effect can be exploited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exploitability {
    Practical,
    Difficult,
    Theoretical,
}

/// How many users or tenants the demonstrated impact reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AffectedUsers {
    None,
    Some,
    Many,
    All,
}

/// Program-specific priority policy. When a program publishes exclusions,
/// class overrides, or a cap, these win over the general mapping.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BugcrowdProgramPolicy {
    /// Classes the program excludes (matched case-insensitively by slug or
    /// token, like [`super::severity::ProgramPolicy`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_classes: Vec<String>,
    /// Class-specific priority overrides, keyed by class slug (lowercase).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub class_overrides: BTreeMap<String, BugcrowdPriority>,
    /// The most severe priority the program will accept. A P2 finding under
    /// a P3 cap is rated P3, with the cap named in the rationale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_cap: Option<BugcrowdPriority>,
}

impl BugcrowdProgramPolicy {
    fn matches(list: &[String], class: &str) -> Option<String> {
        let tokens = |text: &str| -> Vec<String> {
            text.to_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|t| t.len() >= 2)
                .map(str::to_string)
                .collect()
        };
        let needle = tokens(class);
        if needle.is_empty() {
            return None;
        }
        list.iter()
            .find(|entry| {
                let entry_tokens = tokens(entry);
                !entry_tokens.is_empty() && entry_tokens.iter().any(|t| needle.contains(t))
            })
            .cloned()
    }

    fn override_for(&self, class: &str) -> Option<BugcrowdPriority> {
        let slug = class.trim().to_lowercase();
        self.class_overrides.get(&slug).copied().or_else(|| {
            self.class_overrides
                .iter()
                .find(|(key, _)| key.trim().eq_ignore_ascii_case(&slug))
                .map(|(_, priority)| *priority)
        })
    }
}

/// Everything the classifier is allowed to consider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriorityInput {
    /// Confidence of the evidence backing the claim. Only `Confirmed` can
    /// produce P1–P4.
    pub evidence_confidence: EvidenceConfidence,
    pub confidentiality: ImpactLevel,
    pub integrity: ImpactLevel,
    pub availability: ImpactLevel,
    pub privileges: PrivilegesRequired,
    pub user_interaction: UserInteraction,
    pub exploitability: Exploitability,
    pub affected_users: AffectedUsers,
    pub scope_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_impact: Option<String>,
    /// Vulnerability class slug, used for policy matching only — never as a
    /// severity input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vulnerability_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_policy: Option<BugcrowdProgramPolicy>,
}

impl Default for PriorityInput {
    fn default() -> Self {
        Self {
            evidence_confidence: EvidenceConfidence::Inconclusive,
            confidentiality: ImpactLevel::None,
            integrity: ImpactLevel::None,
            availability: ImpactLevel::None,
            privileges: PrivilegesRequired::None,
            user_interaction: UserInteraction::None,
            exploitability: Exploitability::Theoretical,
            affected_users: AffectedUsers::None,
            scope_changed: false,
            business_impact: None,
            vulnerability_class: None,
            program_policy: None,
        }
    }
}

/// The classifier's output, including the factors that produced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriorityAssessment {
    /// Final priority. P5 whenever the evidence is not confirmed or policy
    /// excludes the class.
    pub priority: BugcrowdPriority,
    /// Whether this is a confirmed vulnerability (P1–P4 with confirmed
    /// evidence). P5 is never a confirmed vulnerability.
    pub confirmed_vulnerability: bool,
    /// What the priority would be if the unconfirmed impact were later
    /// demonstrated. `None` once confirmed or when no impact is recorded.
    /// Carried for triage context only; it is not a rating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisional_priority: Option<BugcrowdPriority>,
    /// Factors that changed or capped the rating.
    pub factors: Vec<String>,
    /// Human-readable justification tied to demonstrated impact and policy.
    pub rationale: String,
    /// Whether the program policy excluded this class.
    pub excluded_by_policy: bool,
}

/// Classify a finding's Bugcrowd priority from demonstrated evidence.
pub fn classify(input: &PriorityInput) -> PriorityAssessment {
    let policy = input.program_policy.as_ref();
    let class = input.vulnerability_class.as_deref();

    // Policy exclusion applies regardless of evidence strength.
    if let (Some(policy), Some(class)) = (policy, class)
        && let Some(entry) = BugcrowdProgramPolicy::matches(&policy.excluded_classes, class)
    {
        return PriorityAssessment {
            priority: BugcrowdPriority::P5,
            confirmed_vulnerability: false,
            provisional_priority: None,
            factors: vec![format!("excluded by program policy entry \"{entry}\"")],
            rationale: format!(
                "The program excludes \"{entry}\"; the finding is recorded as informational under \
                 this program regardless of technical impact."
            ),
            excluded_by_policy: true,
        };
    }

    let impact_based = priority_from_impact(input);
    let mut factors = impact_factors(input);

    // Rule 1: unconfirmed evidence is never a confirmed P1–P4 vulnerability.
    if !input.evidence_confidence.is_confirmed() {
        let provisional = if impact_based == BugcrowdPriority::P5 {
            None
        } else {
            Some(impact_based)
        };
        let mut rationale = format!(
            "Evidence confidence is {}; no security impact has been confirmed, so the finding is \
             P5 informational and excluded from the confirmed vulnerability count.",
            input.evidence_confidence.as_str()
        );
        if let Some(provisional) = provisional {
            rationale.push_str(&format!(
                " If the demonstrated-impact gap is closed, the impact profile would support {}.",
                provisional.as_str()
            ));
        }
        return PriorityAssessment {
            priority: BugcrowdPriority::P5,
            confirmed_vulnerability: false,
            provisional_priority: provisional,
            factors,
            rationale,
            excluded_by_policy: false,
        };
    }

    let mut priority = impact_based;

    // Policy overrides replace the general rating for the class.
    if let (Some(policy), Some(class)) = (policy, class) {
        if let Some(override_priority) = policy.override_for(class) {
            factors.push(format!(
                "program override for \"{class}\": {}",
                override_priority.as_str()
            ));
            priority = override_priority;
        }
        if let Some(cap) = policy.priority_cap
            && priority.rank() < cap.rank()
        {
            factors.push(format!(
                "program priority cap {} applied to {}",
                cap.as_str(),
                priority.as_str()
            ));
            priority = cap;
        }
    }

    let rationale = format!(
        "Priority {} ({}) from demonstrated impact: confidentiality {}, integrity {}, \
         availability {}; affected users {}; privileges {}; user interaction {}; \
         exploitability {}; scope {}. {}",
        priority.as_str(),
        priority.description(),
        impact_word(input.confidentiality),
        impact_word(input.integrity),
        impact_word(input.availability),
        affected_word(input.affected_users),
        privileges_word(input.privileges),
        match input.user_interaction {
            UserInteraction::None => "none",
            UserInteraction::Required => "required",
        },
        exploit_word(input.exploitability),
        if input.scope_changed {
            "changed"
        } else {
            "unchanged"
        },
        input
            .business_impact
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("Demonstrated business consequence: {s}."))
            .unwrap_or_default()
    );

    PriorityAssessment {
        priority,
        confirmed_vulnerability: priority.is_confirmed_vulnerability(),
        provisional_priority: None,
        factors,
        rationale,
        excluded_by_policy: false,
    }
}

/// Impact-only priority used for confirmed findings. Modifiers only move a
/// rating *down*: nothing here can inflate a limited impact into P1.
fn priority_from_impact(input: &PriorityInput) -> BugcrowdPriority {
    let c = input.confidentiality;
    let i = input.integrity;
    let a = input.availability;
    let max = c.max(i).max(a);
    if max == ImpactLevel::None {
        return BugcrowdPriority::P5;
    }

    if max == ImpactLevel::High {
        let confidentiality_or_integrity = c == ImpactLevel::High || i == ImpactLevel::High;
        if !confidentiality_or_integrity {
            // Availability-only high impact: meaningful but limited scope
            // unless it is trivially broad. Never P1 on availability alone.
            let mut p = if input.affected_users >= AffectedUsers::Many {
                BugcrowdPriority::P2
            } else {
                BugcrowdPriority::P3
            };
            if input.privileges == PrivilegesRequired::High {
                p = p.one_step_less_severe();
            }
            if input.exploitability == Exploitability::Theoretical {
                p = p.one_step_less_severe();
            }
            return p;
        }

        let broad = input.affected_users >= AffectedUsers::Many;
        let easy = input.exploitability == Exploitability::Practical
            && input.privileges != PrivilegesRequired::High
            && input.user_interaction == UserInteraction::None
            && input.affected_users != AffectedUsers::None;
        // P1 requires broad demonstrated impact (many/all users) under
        // practical, low-privilege, no-interaction exploitation. A single
        // cross-tenant object read (scope changed, few users) is P2.
        let mut p = if easy && broad {
            BugcrowdPriority::P1
        } else {
            BugcrowdPriority::P2
        };
        if input.privileges == PrivilegesRequired::High {
            p = p.one_step_less_severe();
        }
        if input.user_interaction == UserInteraction::Required && p == BugcrowdPriority::P1 {
            p = BugcrowdPriority::P2;
        }
        if input.exploitability == Exploitability::Difficult && p == BugcrowdPriority::P1 {
            p = BugcrowdPriority::P2;
        }
        if input.exploitability == Exploitability::Theoretical {
            p = p.at_least(BugcrowdPriority::P3);
        }
        return p;
    }

    // Only low impact on any property.
    let confidentiality_or_integrity = c == ImpactLevel::Low || i == ImpactLevel::Low;
    let broad = input.affected_users >= AffectedUsers::Many;
    let mut p = if confidentiality_or_integrity && broad {
        BugcrowdPriority::P3
    } else {
        BugcrowdPriority::P4
    };
    if input.privileges == PrivilegesRequired::High && p == BugcrowdPriority::P3 {
        p = BugcrowdPriority::P4;
    }
    if input.exploitability == Exploitability::Theoretical && p == BugcrowdPriority::P3 {
        p = BugcrowdPriority::P4;
    }
    p
}

fn impact_factors(input: &PriorityInput) -> Vec<String> {
    let mut factors = Vec::new();
    let max = input
        .confidentiality
        .max(input.integrity)
        .max(input.availability);
    if max == ImpactLevel::None {
        factors.push("no demonstrated confidentiality, integrity, or availability impact".into());
    }
    if input.exploitability == Exploitability::Theoretical {
        factors.push("exploitability is theoretical".into());
    }
    if input.privileges == PrivilegesRequired::High {
        factors.push("high privileges required".into());
    }
    if input.user_interaction == UserInteraction::Required {
        factors.push("user interaction required".into());
    }
    if input.scope_changed {
        factors.push("scope changed".into());
    }
    factors
}

fn impact_word(level: ImpactLevel) -> &'static str {
    match level {
        ImpactLevel::None => "none",
        ImpactLevel::Low => "low",
        ImpactLevel::High => "high",
    }
}

fn affected_word(users: AffectedUsers) -> &'static str {
    match users {
        AffectedUsers::None => "none",
        AffectedUsers::Some => "some",
        AffectedUsers::Many => "many",
        AffectedUsers::All => "all",
    }
}

fn privileges_word(privileges: PrivilegesRequired) -> &'static str {
    match privileges {
        PrivilegesRequired::None => "none",
        PrivilegesRequired::Low => "low",
        PrivilegesRequired::High => "high",
    }
}

fn exploit_word(exploitability: Exploitability) -> &'static str {
    match exploitability {
        Exploitability::Practical => "practical",
        Exploitability::Difficult => "difficult",
        Exploitability::Theoretical => "theoretical",
    }
}

impl PriorityAssessment {
    /// Whether this assessment represents a confirmed vulnerability that
    /// belongs in the confirmed count.
    pub fn counts_as_confirmed(&self) -> bool {
        self.confirmed_vulnerability && self.priority.is_confirmed_vulnerability()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirmed_input() -> PriorityInput {
        PriorityInput {
            evidence_confidence: EvidenceConfidence::Confirmed,
            confidentiality: ImpactLevel::High,
            integrity: ImpactLevel::High,
            availability: ImpactLevel::None,
            privileges: PrivilegesRequired::Low,
            user_interaction: UserInteraction::None,
            exploitability: Exploitability::Practical,
            affected_users: AffectedUsers::Some,
            scope_changed: true,
            business_impact: Some("cross-tenant card data readable".into()),
            vulnerability_class: Some("idor_bola".into()),
            program_policy: None,
        }
    }

    #[test]
    fn confirmed_cross_tenant_read_is_p2_not_automatically_p1() {
        let result = classify(&confirmed_input());
        assert_eq!(result.priority, BugcrowdPriority::P2);
        assert!(result.confirmed_vulnerability);
        assert!(result.rationale.contains("demonstrated impact"));
    }

    #[test]
    fn unverified_evidence_is_always_p5_and_never_a_confirmed_vulnerability() {
        for confidence in [
            EvidenceConfidence::StrongEvidence,
            EvidenceConfidence::Inconclusive,
            EvidenceConfidence::Informational,
            EvidenceConfidence::FalsePositive,
        ] {
            let mut input = confirmed_input();
            input.evidence_confidence = confidence;
            let result = classify(&input);
            assert_eq!(
                result.priority,
                BugcrowdPriority::P5,
                "{confidence:?} must never be rated P1-P4"
            );
            assert!(!result.confirmed_vulnerability);
            assert!(!result.priority.is_confirmed_vulnerability());
            assert!(!result.counts_as_confirmed());
        }
    }

    #[test]
    fn strong_evidence_may_carry_a_provisional_priority_but_not_a_rating() {
        let mut input = confirmed_input();
        input.evidence_confidence = EvidenceConfidence::StrongEvidence;
        let result = classify(&input);
        assert_eq!(result.priority, BugcrowdPriority::P5);
        assert_eq!(result.provisional_priority, Some(BugcrowdPriority::P2));
        assert!(!result.confirmed_vulnerability);
        assert!(
            result.rationale.contains("not") || result.rationale.contains("no security impact")
        );
    }

    #[test]
    fn p1_requires_broad_or_scope_changing_practical_impact() {
        let mut input = confirmed_input();
        input.affected_users = AffectedUsers::All;
        input.privileges = PrivilegesRequired::None;
        // scope_changed is true; all users; no privileges; practical; no interaction
        let result = classify(&input);
        assert_eq!(result.priority, BugcrowdPriority::P1);

        // Same impact but user interaction required cannot be P1.
        let mut interactive = input.clone();
        interactive.user_interaction = UserInteraction::Required;
        assert_eq!(classify(&interactive).priority, BugcrowdPriority::P2);

        // Difficult exploitability cannot be P1.
        let mut difficult = input.clone();
        difficult.exploitability = Exploitability::Difficult;
        assert_eq!(classify(&difficult).priority, BugcrowdPriority::P2);

        // Narrow affected-user set cannot be P1.
        let mut narrow = input;
        narrow.affected_users = AffectedUsers::Some;
        assert_eq!(classify(&narrow).priority, BugcrowdPriority::P2);
    }

    #[test]
    fn high_privileges_required_lowers_the_rating() {
        let mut input = confirmed_input();
        input.privileges = PrivilegesRequired::High;
        assert_eq!(classify(&input).priority, BugcrowdPriority::P3);
    }

    #[test]
    fn theoretical_escalation_is_not_rated_high() {
        let mut input = confirmed_input();
        input.exploitability = Exploitability::Theoretical;
        let result = classify(&input);
        assert!(
            result.priority.rank() >= BugcrowdPriority::P3.rank(),
            "theoretical impact must not receive P1/P2: {:?}",
            result.priority
        );
    }

    #[test]
    fn availability_only_high_impact_is_not_automatically_critical() {
        let input = PriorityInput {
            evidence_confidence: EvidenceConfidence::Confirmed,
            confidentiality: ImpactLevel::None,
            integrity: ImpactLevel::None,
            availability: ImpactLevel::High,
            privileges: PrivilegesRequired::None,
            user_interaction: UserInteraction::None,
            exploitability: Exploitability::Practical,
            affected_users: AffectedUsers::Some,
            scope_changed: false,
            business_impact: None,
            vulnerability_class: Some("resource_exhaustion".into()),
            program_policy: None,
        };
        let result = classify(&input);
        assert_eq!(result.priority, BugcrowdPriority::P3);
    }

    #[test]
    fn no_demonstrated_impact_is_p5_even_when_confirmed_behavior() {
        let mut input = confirmed_input();
        input.confidentiality = ImpactLevel::None;
        input.integrity = ImpactLevel::None;
        input.availability = ImpactLevel::None;
        let result = classify(&input);
        assert_eq!(result.priority, BugcrowdPriority::P5);
        assert!(!result.confirmed_vulnerability);
    }

    #[test]
    fn program_exclusion_turns_a_confirmed_high_into_p5() {
        let mut input = confirmed_input();
        input.affected_users = AffectedUsers::All;
        input.privileges = PrivilegesRequired::None;
        input.program_policy = Some(BugcrowdProgramPolicy {
            excluded_classes: vec!["graphql introspection".into()],
            ..Default::default()
        });
        input.vulnerability_class = Some("graphql_introspection".into());
        let result = classify(&input);
        assert_eq!(result.priority, BugcrowdPriority::P5);
        assert!(result.excluded_by_policy);
        assert!(!result.confirmed_vulnerability);
    }

    #[test]
    fn program_override_and_cap_are_applied_after_evidence_scoring() {
        let mut input = confirmed_input();
        input.program_policy = Some(BugcrowdProgramPolicy {
            priority_cap: Some(BugcrowdPriority::P3),
            ..Default::default()
        });
        let capped = classify(&input);
        assert_eq!(capped.priority, BugcrowdPriority::P3);
        assert!(capped.confirmed_vulnerability);
        assert!(capped.factors.iter().any(|f| f.contains("priority cap")));

        input.program_policy = Some(BugcrowdProgramPolicy {
            class_overrides: BTreeMap::from([("idor_bola".to_string(), BugcrowdPriority::P4)]),
            ..Default::default()
        });
        let overridden = classify(&input);
        assert_eq!(overridden.priority, BugcrowdPriority::P4);
        assert!(overridden.factors.iter().any(|f| f.contains("override")));
    }

    #[test]
    fn priority_maps_to_severity_band() {
        assert_eq!(BugcrowdPriority::P1.severity(), Severity::Critical);
        assert_eq!(BugcrowdPriority::P2.severity(), Severity::High);
        assert_eq!(BugcrowdPriority::P3.severity(), Severity::Medium);
        assert_eq!(BugcrowdPriority::P4.severity(), Severity::Low);
        assert_eq!(BugcrowdPriority::P5.severity(), Severity::Info);
        assert_eq!(BugcrowdPriority::P1.as_str(), "P1");
    }
}
