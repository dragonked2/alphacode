//! Passive bundle inventory. Extracted strings are leads, not verified routes.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BundleInventory {
    pub endpoints: BTreeSet<String>,
    pub hosts: BTreeSet<String>,
    pub parameters: BTreeSet<String>,
    pub feature_flags: BTreeSet<String>,
    pub state_bearing_verbs: BTreeSet<String>,
}

pub fn mine(source: &str) -> BundleInventory {
    static STRINGS: OnceLock<regex::Regex> = OnceLock::new();
    static PARAMS: OnceLock<regex::Regex> = OnceLock::new();
    let strings = STRINGS.get_or_init(|| {
        regex::Regex::new(r#"["'`]([^"'`\s]{1,2048})["'`]"#).expect("static string regex")
    });
    let params = PARAMS.get_or_init(|| {
        regex::Regex::new(r"[?&]([A-Za-z_][A-Za-z0-9_-]*)=").expect("static parameter regex")
    });
    let mut out = BundleInventory::default();
    for captures in strings.captures_iter(source) {
        let value = &captures[1];
        let lower = value.to_ascii_lowercase();
        if let Ok(url) = reqwest::Url::parse(value) {
            if matches!(url.scheme(), "https" | "http") {
                if let Some(host) = url.host_str() {
                    out.hosts.insert(host.to_owned());
                }
                // Do not retain embedded credentials or query-string values.
                out.endpoints.insert(url.path().to_owned());
            }
        } else if value.starts_with('/') && !value.starts_with("//") {
            out.endpoints
                .insert(value.split(['?', '#']).next().unwrap_or(value).to_owned());
        }
        for capture in params.captures_iter(value) {
            out.parameters.insert(capture[1].to_owned());
        }
        if lower.starts_with("feature_") || lower.starts_with("enable_") {
            out.feature_flags.insert(value.to_owned());
        }
        for verb in [
            "setup", "rotate", "reset", "revoke", "redeem", "transfer", "link", "verify", "enable",
            "disable",
        ] {
            if lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == verb)
            {
                out.state_bearing_verbs.insert(verb.to_owned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_is_passive_and_omits_query_secrets() {
        let result = mine(
            r#"fetch("https://api.example/reset?token=secret"); const x='/transfer'; const f='feature_mfa';"#,
        );
        assert!(result.hosts.contains("api.example"));
        assert!(result.endpoints.contains("/reset"));
        assert!(result.parameters.contains("token"));
        assert!(result.state_bearing_verbs.contains("transfer"));
        assert!(result.feature_flags.contains("feature_mfa"));
        assert!(!serde_json::to_string(&result).unwrap().contains("secret"));
    }
}
