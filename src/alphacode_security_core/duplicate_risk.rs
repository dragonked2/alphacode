//! Duplicate-report risk — Doctrine A11 ("duplicates earn nothing") as a
//! mechanism.
//!
//! Internal deduplication ([`super::dedup`]) stops the agent reporting the
//! same root cause twice *within* a run. It says nothing about the outside
//! world: a finding that matches a disclosed report, a program known-issue,
//! or the operator's own prior submissions still earns nothing, and finding
//! that out after writing the full proof is the most expensive way to learn
//! it. This module scores a candidate against a caller-supplied list of
//! known reports *before* proof effort is invested, and returns a priority
//! multiplier in the same shape as `priority_score`'s control-ok factor:
//! exact duplicates collapse toward zero, novel findings keep full value.
//!
//! The check is deliberately conservative: it never *rejects* a finding.
//! It prices the risk so scheduling and reporting order reflect it.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// A report the program (or the operator's history) already knows about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnownReport {
    /// Report or known-issue title, in the program's words.
    pub title: String,
    /// Affected endpoint or surface, as a path or pattern.
    pub endpoint: String,
    /// Vulnerability class label (any spelling; compared case-insensitively).
    pub vuln_class: String,
    /// Where this entry came from: "disclosed", "known_issue", "submitted".
    pub source: String,
}

/// A candidate finding being considered for proof/report effort.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateFinding {
    pub title: String,
    pub endpoint: String,
    pub vuln_class: String,
}

/// The duplicate-risk verdict for one candidate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuplicateRisk {
    /// 0.0 (certain duplicate) .. 1.0 (no resemblance to anything known).
    pub novelty: f64,
    /// Priority multiplier to apply to the candidate's score.
    pub multiplier: f64,
    /// Title of the closest known report, when one is uncomfortably close.
    pub closest_match: Option<String>,
    /// Similarity of the closest match, 0.0..=1.0.
    pub closest_similarity: f64,
}

fn tokens(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 3)
        .map(str::to_string)
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    intersection / union
}

/// Endpoint similarity: exact path, or one path is the other with an id
/// segment changed (the classic `/orders/123` vs `/orders/456` duplicate).
fn endpoint_similarity(a: &str, b: &str) -> f64 {
    let norm = |p: &str| {
        p.trim_matches('/')
            .split('/')
            .map(|seg| {
                if !seg.is_empty() && seg.bytes().all(|c| c.is_ascii_digit()) {
                    "{id}"
                } else {
                    seg
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    };
    let (na, nb) = (norm(a), norm(b));
    if na == nb {
        return 1.0;
    }
    let (ta, tb) = (tokens(&na), tokens(&nb));
    jaccard(&ta, &tb)
}

/// Score one candidate against the known-report list.
///
/// Similarity blends title tokens (0.5), endpoint shape (0.3) and class
/// equality (0.2). The multiplier is `1 - 0.9 * similarity` for the closest
/// match, so only a near-exact duplicate (same class, same endpoint shape,
/// same title vocabulary) collapses the candidate's priority; a partial
/// resemblance merely discounts it.
pub fn duplicate_risk(candidate: &CandidateFinding, known: &[KnownReport]) -> DuplicateRisk {
    let cand_title = tokens(&candidate.title);
    let cand_class = candidate.vuln_class.to_lowercase();
    let mut best: Option<(f64, String)> = None;
    for report in known {
        let title_sim = jaccard(&cand_title, &tokens(&report.title));
        let endpoint_sim = endpoint_similarity(&candidate.endpoint, &report.endpoint);
        let class_sim = if cand_class == report.vuln_class.to_lowercase() {
            1.0
        } else {
            0.0
        };
        let similarity = 0.5 * title_sim + 0.3 * endpoint_sim + 0.2 * class_sim;
        if best.as_ref().is_none_or(|(s, _)| similarity > *s) {
            best = Some((similarity, report.title.clone()));
        }
    }
    let (closest_similarity, closest_match) = match best {
        Some((sim, title)) if sim >= 0.45 => (sim, Some(title)),
        Some((sim, _)) => (sim, None),
        None => (0.0, None),
    };
    let multiplier = (1.0 - 0.9 * closest_similarity).clamp(0.1, 1.0);
    DuplicateRisk {
        novelty: 1.0 - closest_similarity,
        multiplier,
        closest_match,
        closest_similarity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Vec<KnownReport> {
        vec![KnownReport {
            title: "IDOR in order details endpoint allows viewing other users orders".into(),
            endpoint: "/api/orders/{id}".into(),
            vuln_class: "idor_bola".into(),
            source: "disclosed".into(),
        }]
    }

    #[test]
    fn exact_duplicate_collapses_priority() {
        let candidate = CandidateFinding {
            title: "IDOR in order details endpoint allows viewing other users orders".into(),
            endpoint: "/api/orders/123".into(),
            vuln_class: "idor_bola".into(),
        };
        let risk = duplicate_risk(&candidate, &known());
        assert!(risk.closest_match.is_some());
        assert!(risk.multiplier <= 0.2, "multiplier {}", risk.multiplier);
        assert!(risk.novelty <= 0.2);
    }

    #[test]
    fn novel_finding_keeps_full_priority() {
        let candidate = CandidateFinding {
            title: "Stored XSS in invoice PDF generation".into(),
            endpoint: "/api/invoices/render".into(),
            vuln_class: "xss".into(),
        };
        let risk = duplicate_risk(&candidate, &known());
        assert!(risk.closest_match.is_none());
        assert!(risk.multiplier > 0.8, "multiplier {}", risk.multiplier);
    }

    #[test]
    fn same_endpoint_different_class_is_discounted_not_collapsed() {
        let candidate = CandidateFinding {
            title: "Rate limit missing on order details endpoint".into(),
            endpoint: "/api/orders/999".into(),
            vuln_class: "rate_limit_bypass".into(),
        };
        let risk = duplicate_risk(&candidate, &known());
        assert!(risk.multiplier > 0.2, "multiplier {}", risk.multiplier);
        assert!(risk.multiplier < 1.0, "multiplier {}", risk.multiplier);
    }

    #[test]
    fn empty_known_list_is_fully_novel() {
        let candidate = CandidateFinding {
            title: "Anything".into(),
            endpoint: "/x".into(),
            vuln_class: "ssrf".into(),
        };
        let risk = duplicate_risk(&candidate, &[]);
        assert_eq!(risk.multiplier, 1.0);
        assert_eq!(risk.novelty, 1.0);
        assert!(risk.closest_match.is_none());
    }
}
