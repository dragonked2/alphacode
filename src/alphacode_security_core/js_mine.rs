//! Passive bundle inventory. Extracted strings are leads, not verified routes.
//!
//! Mining runs over [`super::js_lexer`] tokens, never over raw text with a
//! regular expression. The distinction is the difference between "this bundle has
//! no endpoints" and "the pattern silently failed": a comment, a regex literal or
//! a template substitution analyzed as if it were string content produces a
//! plausible-looking empty result with no error to notice.
//!
//! Two rules keep the inventory honest about what it does not know:
//!
//! * A path containing a template interpolation is reported with its literal
//!   prefix and its placeholder separately (`/v1/items/` + `id`), because
//!   `/v1/items//detail` is not a URL that can be fetched. The prefix is still a
//!   lead — it is the shape of a real route.
//! * Truncated input is reported through [`BundleInventory::unterminated`].
//!   A partial bundle yields a partial inventory, and the caller can say so
//!   instead of concluding the bundle was empty.

use super::js_lexer::{Token, lex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What a bundle revealed. Every field is a set of *passive* observations: no
/// request was made and no string was executed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleInventory {
    /// Path-only references (`/api/items`), query and fragment stripped. Values
    /// are never retained.
    pub endpoints: BTreeSet<String>,
    /// Absolute HTTP(S) hosts referenced by the bundle.
    pub hosts: BTreeSet<String>,
    /// Query/body parameter names seen in candidate references.
    pub parameters: BTreeSet<String>,
    /// `feature_*` / `enable_*` style flags.
    pub feature_flags: BTreeSet<String>,
    /// State-changing verbs present in candidate references.
    pub state_bearing_verbs: BTreeSet<String>,
    /// Path prefixes whose remaining segment is a template interpolation, e.g.
    /// `/v1/items/` from `` `${base}/v1/items/${id}` ``. These are route shapes,
    /// not fetchable endpoints, so they are reported separately rather than
    /// merged into `endpoints` where they would look testable.
    pub placeholder_routes: BTreeSet<String>,
    /// Number of constructs the lexer could not terminate. Non-zero means the
    /// input was truncated and this inventory is incomplete.
    pub unterminated: usize,
}

impl BundleInventory {
    /// One-line summary for a tool result, so the caller sees the shape of what
    /// was found without paging the sets.
    pub fn summary(&self) -> String {
        format!(
            "{} endpoints, {} hosts, {} parameters, {} placeholder routes, {} truncated constructs",
            self.endpoints.len(),
            self.hosts.len(),
            self.parameters.len(),
            self.placeholder_routes.len(),
            self.unterminated
        )
    }

    /// Whether the bundle yielded nothing at all.
    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
            && self.hosts.is_empty()
            && self.parameters.is_empty()
            && self.feature_flags.is_empty()
            && self.placeholder_routes.is_empty()
    }
}

/// Parameters worth recording. A query string of `?a=1&b=2` is a template, not
/// an inventory, and recording single-letter keys buries the real ones.
fn worth_recording_parameter(name: &str) -> bool {
    name.len() >= 2
        && !name.chars().all(|c| c.is_ascii_digit())
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "v" | "t" | "ts" | "cb" | "_" | "cache" | "rand" | "nocache"
        )
}

/// State-bearing verbs worth flagging. These are the operations where an
/// authorization mistake has a lasting effect.
const STATE_BEARING_VERBS: &[&str] = &[
    "setup",
    "rotate",
    "reset",
    "revoke",
    "redeem",
    "transfer",
    "invite",
    "accept",
    "verify",
    "enable",
    "disable",
    "delete",
    "delete_user",
    "delete_account",
    "approve",
    "promote",
    "grant",
    "share",
    "export",
    "import",
    "impersonate",
    "sudo",
    "admin",
    "impersonation",
    "password",
    "recovery",
    "migrate",
];

/// Mine a bundle's source text.
pub fn mine(source: &str) -> BundleInventory {
    let lexed = lex(source);
    let mut out = BundleInventory {
        unterminated: lexed.unterminated,
        ..Default::default()
    };

    for token in &lexed.tokens {
        let Token::Str {
            value,
            placeholders,
            ..
        } = token
        else {
            continue;
        };
        record_string_reference(value, placeholders, &mut out);
    }
    out
}

/// Record one string literal found in a bundle.
///
/// Public so a caller that already lexed a bundle (the `recon_js` tool, which
/// lexes once and shares the token stream across every consumer) can feed that
/// stream here instead of re-lexing the source.
pub fn record_string_reference(value: &str, placeholders: &[String], out: &mut BundleInventory) {
    if placeholders.is_empty() {
        record_reference(value, false, out);
    } else {
        // A template literal decodes to its literal text with the
        // interpolations removed, so `/a/${x}/b/${y}` becomes `/a//b/`. Each
        // literal run between interpolations is a real route shape, and every
        // one is reported: taking only the leading run dropped `/b/` for a route
        // with two parameters, which under-reported exactly the routes worth
        // testing.
        //
        // The gap marker is the empty string between two `/`. Splitting on `//`
        // would consume both slashes and lose the trailing `/` that makes the
        // run a *prefix* (`/v1/items` instead of `/v1/items/`), so the marker is
        // matched explicitly instead.
        for run in literal_runs(value) {
            record_reference(&run, true, out);
        }
        // A template with no literal text (`${a}${b}`) carries no route, so
        // nothing is recorded for it, which is correct.
    }
    for placeholder in placeholders {
        if let Some(name) = placeholder
            .rsplit(['.', '?', '[', ']', '(', ')', ' '])
            .find(|part| !part.is_empty())
            && worth_recording_parameter(name)
        {
            out.parameters.insert(name.to_string());
        }
    }
}

/// Literal runs of a decoded template literal, as route prefixes.
///
/// The lexer removes each `${...}` interpolation, so the runs are separated by
/// the empty segment between the two slashes that surrounded it. Each run keeps
/// the slash that preceded its interpolation, because that slash is what makes
/// it a prefix rather than a complete path.
fn literal_runs(decoded: &str) -> Vec<String> {
    let mut runs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = decoded.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '/' {
            current.push(c);
            continue;
        }
        // `//` marks an interpolation gap. The slash that *ends* the run is the
        // first of the pair, so it has to be re-attached: without it the run
        // reads as a complete path (`/v1/items`) instead of the prefix it
        // actually is (`/v1/items/`), and the model would probe a route that
        // does not exist. The second slash opens the next run.
        if chars.peek() == Some(&'/') {
            chars.next();
            let run = current.trim();
            if !run.is_empty() {
                runs.push(format!("{run}/"));
            }
            current = String::from("/");
            continue;
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        runs.push(current.trim().to_string());
    }
    runs.into_iter()
        .filter(|run| run.starts_with('/'))
        .collect()
}

/// Record one candidate reference.
fn record_reference(raw: &str, from_template: bool, out: &mut BundleInventory) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    // A full URL: keep the host, and the path as an endpoint.
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        if matches!(url.scheme(), "https" | "http") {
            if let Some(host) = url.host_str()
                && !host.is_empty()
            {
                out.hosts.insert(host.to_owned());
            }
            let path = url.path();
            if path.len() > 1 {
                out.endpoints.insert(path.to_owned());
            }
            record_query(url.query(), out);
            record_verbs(path, out);
        }
        return;
    }
    // A root-relative path. `//host` is protocol-relative and is not a path.
    if let Some(rest) = trimmed.strip_prefix('/')
        && !rest.starts_with('/')
    {
        let path: &str = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        if path.len() > 1 && !path.contains(' ') {
            if from_template {
                out.placeholder_routes.insert(path.to_owned());
            } else {
                out.endpoints.insert(path.to_owned());
            }
        }
        if let Some(query) = trimmed.split_once('?').map(|(_, q)| q) {
            let query = query.split('#').next().unwrap_or(query);
            record_query(Some(query), out);
        }
        record_verbs(path, out);
        return;
    }
    // Not a reference. Feature flags are the one non-reference string worth
    // keeping, because they name server behavior the UI gates on.
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("feature_") || lower.starts_with("enable_"))
        && trimmed.len() <= 128
        && trimmed
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        out.feature_flags.insert(trimmed.to_owned());
    }
}

fn record_query(query: Option<&str>, out: &mut BundleInventory) {
    let Some(query) = query else {
        return;
    };
    for pair in query.split('&') {
        let Some((name, _value)) = pair.split_once('=') else {
            continue;
        };
        if worth_recording_parameter(name) {
            out.parameters.insert(name.to_owned());
        }
    }
}

fn record_verbs(path: &str, out: &mut BundleInventory) {
    for segment in path.split(['/', '-', '_', '.']) {
        let lower = segment.to_ascii_lowercase();
        if STATE_BEARING_VERBS.contains(&lower.as_str()) {
            out.state_bearing_verbs.insert(lower);
        }
    }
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

    #[test]
    fn endpoints_hidden_behind_a_comment_quote_are_still_found() {
        // The regression this module exists for: a stray apostrophe in a comment
        // used to consume the rest of the bundle.
        let source =
            "// don't remove\nfetch('/api/items');\n/* isn't this neat */\nfetch('/api/users');";
        let result = mine(source);
        assert!(result.endpoints.contains("/api/items"), "{result:?}");
        assert!(result.endpoints.contains("/api/users"), "{result:?}");
        assert_eq!(result.unterminated, 0);
    }

    #[test]
    fn a_regex_literal_is_not_mined_as_a_path() {
        let source = r#"var p = /\/api\/internal\/secret/; fetch('/api/public');"#;
        let result = mine(source);
        assert!(result.endpoints.contains("/api/public"), "{result:?}");
        assert!(
            !result.endpoints.iter().any(|e| e.contains("internal")),
            "{result:?}"
        );
    }

    #[test]
    fn template_routes_are_reported_with_their_prefix_and_placeholder() {
        let source = "const u = `${BASE}/v1/items/${itemId}/tokens`;";
        let result = mine(source);
        assert!(
            result.placeholder_routes.contains("/v1/items/"),
            "{result:?}"
        );
        // The un-fetchable concatenation is not presented as an endpoint.
        assert!(
            !result.endpoints.contains("/v1/items//tokens"),
            "{result:?}"
        );
        assert!(result.parameters.contains("itemId"), "{result:?}");
    }

    #[test]
    fn every_literal_run_of_a_multi_interpolation_template_is_reported() {
        // `/a/${x}/b/${y}` has two literal runs. Reporting only the first lost
        // `/b/`, so a route with two parameters looked like a bare prefix.
        let result = mine("const u = `/api/v2/org/${orgId}/items/${itemId}`;");
        assert!(
            result.placeholder_routes.contains("/api/v2/org/"),
            "leading run missing: {result:?}"
        );
        assert!(
            result.placeholder_routes.contains("/items/"),
            "trailing run was dropped: {result:?}"
        );
        assert!(result.parameters.contains("orgId"), "{result:?}");
        assert!(result.parameters.contains("itemId"), "{result:?}");
    }

    #[test]
    fn a_template_of_only_interpolations_reports_no_route() {
        let result = mine("const u = `${a}${b}`;");
        assert!(result.placeholder_routes.is_empty(), "{result:?}");
        assert!(result.endpoints.is_empty(), "{result:?}");
    }

    #[test]
    fn a_concretely_built_template_path_is_still_an_endpoint_shape() {
        let source = "const u = `/api/v2/report/${id}`;";
        let result = mine(source);
        assert!(
            result.placeholder_routes.contains("/api/v2/report/"),
            "{result:?}"
        );
    }

    #[test]
    fn truncated_input_is_reported() {
        let result = mine("fetch('/api/a'); /* never closed");
        assert_eq!(result.unterminated, 1);
        assert!(result.endpoints.contains("/api/a"));
        assert!(result.summary().contains("truncated"));
    }

    #[test]
    fn escaped_slashes_in_urls_are_decoded_into_a_host_and_path() {
        let source = r#"fetch("https:\/\/api.example.com\/v3\/things");"#;
        let result = mine(source);
        assert!(result.hosts.contains("api.example.com"), "{result:?}");
        assert!(result.endpoints.contains("/v3/things"), "{result:?}");
    }

    #[test]
    fn noise_parameters_are_filtered_out() {
        let result = mine("fetch('/api/x?t=1&v=2&id=3&_=4&userId=5');");
        assert!(result.parameters.contains("id"), "{result:?}");
        assert!(result.parameters.contains("userId"), "{result:?}");
        for noise in ["t", "v", "_"] {
            assert!(!result.parameters.contains(noise), "{noise} in {result:?}");
        }
    }

    #[test]
    fn protocol_relative_references_are_not_endpoints() {
        let result = mine("x='//cdn.example/asset.js';");
        assert!(result.endpoints.is_empty(), "{result:?}");
    }

    #[test]
    fn prose_strings_do_not_become_endpoints() {
        let result = mine("t('Item not found'); t('Enter your password'); x='feature_dark_mode';");
        assert!(result.endpoints.is_empty(), "{result:?}");
        assert!(result.feature_flags.contains("feature_dark_mode"));
    }

    #[test]
    fn state_bearing_verbs_are_detected_from_paths() {
        let result =
            mine("fetch('/api/account/reset-password'); fetch('/api/org/transfer-ownership');");
        assert!(result.state_bearing_verbs.contains("reset"), "{result:?}");
        assert!(
            result.state_bearing_verbs.contains("transfer"),
            "{result:?}"
        );
        assert!(
            result.state_bearing_verbs.contains("password"),
            "{result:?}"
        );
    }

    #[test]
    fn an_empty_bundle_is_reported_as_empty_not_as_a_finding() {
        let result = mine("var x = 1;");
        assert!(result.is_empty());
        assert_eq!(result.unterminated, 0);
    }
}
