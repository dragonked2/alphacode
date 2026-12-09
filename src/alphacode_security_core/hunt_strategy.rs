//! Evidence and program preferences used to choose the next hunting question.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProgramRules {
    pub assets: Vec<String>,
    pub excluded_classes: Vec<String>,
    pub rewarded_classes: Vec<String>,
    pub safe_harbor_notes: Vec<String>,
    pub max_rate_rps: Option<u32>,
    pub source_text: String,
}

impl ProgramRules {
    /// Read common policy headings and bullets, retaining the original text so
    /// unrecognised clauses remain available to the researcher and report.
    pub fn parse(text: &str) -> Self {
        let mut rules = Self {
            source_text: text.to_owned(),
            ..Self::default()
        };
        let mut section = String::new();
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let lower = line.to_lowercase();
            if line.starts_with('#') || line.ends_with(':') {
                section = lower.trim_matches(['#', ':', ' ']).to_owned();
            }
            let value = line.trim_start_matches(['-', '*', '+', ' ']).trim();
            if section.contains("out of scope") || section.contains("excluded") {
                if !line.starts_with('#') && !line.ends_with(':') {
                    rules.excluded_classes.push(value.to_owned());
                }
            } else if section.contains("reward") || section.contains("eligible") {
                if !line.starts_with('#') && !line.ends_with(':') {
                    rules.rewarded_classes.push(value.to_owned());
                }
            } else if section.contains("safe harbor")
                || lower.contains("safe harbor")
                || lower.contains("safe-harbor")
            {
                rules.safe_harbor_notes.push(value.to_owned());
            } else if section.contains("scope") || section.contains("asset") {
                for token in value.split_whitespace() {
                    let token = token.trim_matches(['`', ',', ';', '(', ')']);
                    if token.contains('.') && !token.starts_with('#') {
                        rules.assets.push(token.to_owned());
                    }
                }
            }
            let words: Vec<_> = lower.split_whitespace().collect();
            for (index, word) in words.iter().enumerate() {
                let number = word
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .parse::<u32>();
                let Ok(number) = number else {
                    continue;
                };
                if number == 0 {
                    continue;
                }
                let suffix = words[index + 1..].join(" ");
                let rate = if word.ends_with("rps")
                    || suffix.starts_with("rps")
                    || suffix.starts_with("requests per second")
                {
                    Some(number)
                } else if word.ends_with("rpm")
                    || suffix.starts_with("rpm")
                    || suffix.starts_with("requests per minute")
                {
                    Some(number.div_ceil(60).max(1))
                } else {
                    None
                };
                if let Some(rate) = rate {
                    rules.max_rate_rps = Some(
                        rules
                            .max_rate_rps
                            .map_or(rate, |previous| previous.min(rate)),
                    );
                }
            }
        }
        rules.assets.sort();
        rules.assets.dedup();
        rules
    }

    /// Preferences influence ranking, never create another execution gate.
    pub fn priority_adjustment(&self, class: &str) -> i64 {
        let class_words = words(class);
        let matches = |entry: &String| !class_words.is_disjoint(&words(entry));
        let reward = self.rewarded_classes.iter().any(matches);
        let excluded = self.excluded_classes.iter().any(matches);
        i64::from(reward) * 200 - i64::from(excluded) * 500
    }
}

fn words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 2)
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HuntObservations {
    pub urls: Vec<String>,
    pub services: Vec<String>,
}

impl HuntObservations {
    /// Form a falsifiable question from the observed attack surface, rather
    /// than treating a scanner phase as evidence of a vulnerability.
    pub fn question(&self, class: &str, description: &str) -> String {
        let surfaces = self
            .urls
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "Hypothesis ({class}): {description}. Observed surfaces: {surfaces}. Test for a differential effect against an owned control; scanner output alone is not proof."
        )
    }

    pub fn payoff(&self, class: &str, tool: &str) -> i64 {
        let surface = self.urls.join(" ").to_lowercase();
        let stack = self.services.join(" ").to_lowercase();
        let class = class.to_lowercase();
        let mut score = 0;
        if self.urls.is_empty()
            && matches!(
                tool,
                "subfinder" | "httpx" | "katana" | "gau" | "waybackurls"
            )
        {
            score += 400;
        }
        if surface.contains('?')
            && (class.contains("sqli")
                || class.contains("xss")
                || matches!(tool, "sqlmap" | "dalfox"))
        {
            score += 160;
        }
        if [
            "/users/",
            "/accounts/",
            "/orders/",
            "/api/",
            "tenant",
            "org_id",
            "user_id",
        ]
        .iter()
        .any(|part| surface.contains(part))
            && (class.contains("idor") || class.contains("bola") || class.contains("authorization"))
        {
            score += 250;
        }
        if [
            "checkout", "refund", "coupon", "payment", "transfer", "quantity",
        ]
        .iter()
        .any(|part| surface.contains(part))
            && (class.contains("business") || class.contains("race") || class.contains("logic"))
        {
            score += 300;
        }
        if stack.contains("graphql") && class.contains("graphql") {
            score += 180;
        }
        score
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialOutcome {
    UsefulEvidence,
    NoDiscriminatingEvidence,
    ExecutionFailed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HypothesisTrial {
    pub task_id: String,
    pub question: String,
    pub outcome: TrialOutcome,
    pub evidence_fingerprint: String,
    pub result_summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_prioritizes_rewards_and_controls_rate_without_new_gates() {
        let rules = ProgramRules::parse(
            "# In scope\n- https://api.example.test\n# Out of scope\n- denial of service\n# Rewarded classes\n- idor authorization\n# Rate limits\n60 requests per minute\n# Safe harbor\nGood-faith testing is covered.",
        );
        assert_eq!(rules.assets, ["https://api.example.test"]);
        assert_eq!(rules.max_rate_rps, Some(1));
        assert!(rules.priority_adjustment("idor") > rules.priority_adjustment("denial of service"));
        assert!(!rules.safe_harbor_notes.is_empty());
    }
    #[test]
    fn observed_surface_changes_the_best_question() {
        let observations = HuntObservations {
            urls: vec!["https://local.test/api/orders/7?user_id=2".into()],
            services: vec![],
        };
        assert!(
            observations.payoff("idor", "skill_manage") > observations.payoff("dns", "subfinder")
        );
        assert!(
            observations
                .question("idor", "cross tenant ownership")
                .contains("/api/orders/7")
        );
    }
}
