//! Deterministic engagement-scope enforcement.
//!
//! This is the single source of truth for "is this host/URL in scope?" for
//! every network-capable tool. It is pure decision logic with no I/O, no tool
//! registration, and no provider dependence, so it is unit-testable in
//! isolation and cannot be influenced by an LLM, a target-controlled response,
//! or a misbehaving tool.
//!
//! Policy is fail-closed **when an allowlist actually exists**: a target that
//! matches no in-scope rule is denied in an enforcing engagement. Explicit
//! out-of-scope rules always win over in-scope rules, so redirects and
//! discovered subdomains can never silently widen the engagement.
//!
//! See `alphacode_app_core::tool::scope` for the per-session wiring that turns
//! this module into a gate in front of every tool call.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use super::probe_runtime::{HostPacingProfile, HostRateLimiter};

/// A parsed, human-authored scope rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ScopePattern {
    /// Exact hostname match. `Host("api.example.com")` matches only
    /// `api.example.com`, not `example.com` or `x.api.example.com`.
    Host(String),
    /// Domain and all subdomains: `Domain("example.com")` matches
    /// `example.com` and `api.example.com`.
    Domain(String),
    /// Subdomains only, not the apex: `SubdomainsOf("example.com")` (from
    /// `*.example.com`) matches `api.example.com` but not `example.com`.
    SubdomainsOf(String),
    /// Exact IP address (v4 or v6).
    Ip(IpAddr),
    /// IPv4 CIDR range, e.g. `203.0.113.0/24`. Network bits are stored
    /// pre-masked so matching is a single shift + compare.
    Ipv4Cidr { network: u32, prefix: u8 },
    /// URL-path prefix, e.g. `https://example.com/api`. Restricts the parsed
    /// origin and normalized path at a segment boundary. An explicit query
    /// also has to match; useful for API-only scopes on a shared host.
    UrlPrefix(String),
}

/// Exact-host rule body (`=…` / `host:…`): a hostname or IP only.
/// Port/path/userinfo forms are refused for the same reason as the
/// bare-host fallthrough in [`ScopePattern::parse`] — extraction would
/// silently widen the rule.
fn parse_exact_host(exact: &str) -> Option<ScopePattern> {
    let exact = exact.trim();
    let bracketed_v6 = exact
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok());
    if !bracketed_v6 && exact.contains(['/', ':', '@', '*']) {
        return None;
    }
    normalize_host(exact).map(ScopePattern::Host)
}

impl ScopePattern {
    /// Parse one human-authored rule into a pattern. Accepts, in order:
    /// `203.0.113.5/24`, an IP literal, `*.example.com`, an exact host
    /// (`=api.example.com`, or `host:api.example.com` — the form
    /// [`ScopePattern::describe`] renders, so a described rule re-parses),
    /// a full URL prefix, and everything else as a hostname/domain.
    ///
    /// A bare host (`api.example.com`) stays a [`ScopePattern::Domain`]:
    /// it matches the apex and all its subdomains. Only the `=` / `host:`
    /// forms produce [`ScopePattern::Host`], which matches that hostname
    /// alone.
    pub fn parse(input: &str) -> Option<ScopePattern> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(cidr) = parse_ipv4_cidr(trimmed) {
            return Some(cidr);
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Some(ScopePattern::Ip(ip));
        }
        if let Some(suffix) = trimmed.strip_prefix("*.") {
            let suffix = suffix.trim();
            // A suffix carrying a port/path/userinfo would be stored
            // verbatim and never match (or match the wrong thing);
            // refuse it instead of installing a dead rule.
            if !suffix.is_empty()
                && !suffix.contains(['/', ':', '@', '*'])
                && normalize_host(suffix).is_some()
            {
                return Some(ScopePattern::SubdomainsOf(suffix.to_ascii_lowercase()));
            }
            return None;
        }
        // Exact host. `=` has no other meaning in a rule and cannot occur
        // in a hostname; `host:` is the canonical rendering from
        // `describe()`, accepted case-insensitively. Both are checked here,
        // before the bare-host fallthrough below, so neither can be mistaken
        // for a domain rule.
        if let Some(exact) = trimmed.strip_prefix('=') {
            return parse_exact_host(exact);
        }
        if trimmed
            .as_bytes()
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"host:"))
        {
            return parse_exact_host(trimmed[5..].trim());
        }
        if trimmed.contains("://") {
            return Some(ScopePattern::UrlPrefix(trimmed.to_string()));
        }
        // Bare host/domain fallthrough. `normalize_host` is a
        // target-side extractor: it strips ports, paths and userinfo,
        // so `example.com/api`, `example.com:8080` and
        // `user@example.com` would silently widen to the whole domain,
        // and an IPv6 CIDR (`2001:db8::/32`) would collapse to one
        // address. A rule is operator intent, not a target to extract
        // from — refuse those shapes; a full URL prefix is the way to
        // name an origin/path.
        let bracketed_v6 = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok());
        if bracketed_v6 {
            return normalize_host(trimmed).map(ScopePattern::Domain);
        }
        if trimmed.contains(['/', ':', '@', '*']) {
            return None;
        }
        normalize_host(trimmed).map(ScopePattern::Domain)
    }

    /// Human-readable form for blocking messages and logs.
    pub fn describe(&self) -> String {
        match self {
            ScopePattern::Host(h) => format!("host:{h}"),
            ScopePattern::Domain(d) => format!("domain:{d}"),
            ScopePattern::SubdomainsOf(d) => format!("*.{d}"),
            ScopePattern::Ip(ip) => format!("ip:{ip}"),
            ScopePattern::Ipv4Cidr { prefix, .. } => {
                format!("ipv4_cidr:/{prefix}")
            }
            ScopePattern::UrlPrefix(p) => format!("url_prefix:{p}"),
        }
    }
}

/// Engagement scope: the parsed equivalent of `[scope]` config, plus the
/// derived decision knobs (`fail_closed`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScopePolicy {
    /// Authorized in-scope patterns. Empty means "no allowlist declared".
    #[serde(default)]
    pub in_scope: Vec<ScopePattern>,
    /// Explicit exclusions, evaluated before in-scope and always winning.
    #[serde(default)]
    pub out_of_scope: Vec<ScopePattern>,
    /// Block unmatched targets. Only meaningful when `in_scope` is non-empty;
    /// with no allowlist there is nothing to fail closed against, and the gate
    /// only enforces explicit exclusions.
    pub fail_closed: bool,
    /// Excluded vulnerability classes (class-agnostic scope rule).
    #[serde(default)]
    pub excluded_vuln_classes: Vec<String>,
    /// Max requests per second during active testing.
    pub max_rate_rps: u32,
    /// Max concurrent network operations.
    pub max_concurrent: u32,
    /// Per-host pacing profiles, keyed by normalized hostname (lowercase,
    /// no trailing dot). A host without an entry uses the policy rate
    /// (`max_rate_rps`, burst 1); a zero policy rate means "no policy rate"
    /// and falls back to the limiter default (1 req/s, burst 1). See
    /// [`HostPacingProfile`]: no ARTEX reference exists in this repo, so no
    /// ARTEX-specific rate or burst is assumed — overrides are explicit.
    #[serde(default)]
    pub host_pacing: BTreeMap<String, HostPacingProfile>,
}

impl ScopePolicy {
    /// Build a policy from raw rule lists. `fail_closed` is normalized here so
    /// callers cannot create a policy that denies everything by enabling
    /// enforcement but forgetting to declare any allowlist.
    pub fn from_lists(
        in_scope: &[String],
        out_of_scope: &[String],
        enforce: bool,
        excluded_vuln_classes: &[String],
        max_rate_rps: u32,
        max_concurrent: u32,
    ) -> ScopePolicy {
        let in_scope: Vec<ScopePattern> = in_scope
            .iter()
            .filter_map(|s| ScopePattern::parse(s))
            .collect();
        let out_of_scope: Vec<ScopePattern> = out_of_scope
            .iter()
            .filter_map(|s| ScopePattern::parse(s))
            .collect();
        let fail_closed = enforce && !in_scope.is_empty();
        ScopePolicy {
            in_scope,
            out_of_scope,
            fail_closed,
            excluded_vuln_classes: excluded_vuln_classes.to_vec(),
            max_rate_rps,
            max_concurrent,
            host_pacing: BTreeMap::new(),
        }
    }

    /// One-line human summary of the effective scope, for the hunt-start
    /// confirmation and the status area (P-7): the same string is shown
    /// before a hunt starts and while it runs, so what the operator
    /// confirmed is what the status area keeps displaying.
    pub fn summary(&self) -> String {
        let describe_all = |patterns: &[ScopePattern]| -> String {
            patterns
                .iter()
                .map(ScopePattern::describe)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut parts = Vec::new();
        if self.in_scope.is_empty() {
            parts.push("in: (no allowlist — exclusions only)".to_string());
        } else {
            parts.push(format!("in: {}", describe_all(&self.in_scope)));
        }
        if !self.out_of_scope.is_empty() {
            parts.push(format!("out: {}", describe_all(&self.out_of_scope)));
        }
        parts.push(if self.fail_closed {
            "fail-closed".to_string()
        } else {
            "unmatched targets allowed".to_string()
        });
        if self.max_rate_rps > 0 {
            parts.push(format!("max {} rps", self.max_rate_rps));
        }
        if self.max_concurrent > 0 {
            parts.push(format!("max {} concurrent", self.max_concurrent));
        }
        parts.join(" · ")
    }

    /// Attach per-host pacing profiles (keyed by normalized hostname).
    /// Profiles are consulted by [`ScopePolicy::pacing_profile_for`]; the
    /// policy rate still governs hosts without an entry.
    pub fn with_host_pacing(mut self, host_pacing: BTreeMap<String, HostPacingProfile>) -> Self {
        self.host_pacing = host_pacing
            .into_iter()
            .map(|(host, profile)| (host.trim_end_matches('.').to_ascii_lowercase(), profile))
            .collect();
        self
    }

    /// The pacing profile governing one host: its explicit per-host profile
    /// when present, otherwise the policy rate (`max_rate_rps`, burst 1),
    /// otherwise the limiter default (1 req/s, burst 1) when the policy
    /// declares no rate (0).
    pub fn pacing_profile_for(&self, host: &str) -> HostPacingProfile {
        let key = host.trim_end_matches('.').to_ascii_lowercase();
        if let Some(profile) = self.host_pacing.get(&key) {
            return *profile;
        }
        if self.max_rate_rps > 0 {
            HostPacingProfile {
                requests_per_second: self.max_rate_rps,
                burst: 1,
            }
        } else {
            HostPacingProfile::default()
        }
    }

    /// Build the per-host limiter for this policy: the policy rate (or the
    /// limiter default when the rate is 0) as the default profile, plus the
    /// explicit per-host profiles.
    pub fn host_rate_limiter(&self) -> HostRateLimiter {
        HostRateLimiter::from_profiles(
            if self.max_rate_rps > 0 {
                HostPacingProfile {
                    requests_per_second: self.max_rate_rps,
                    burst: 1,
                }
            } else {
                HostPacingProfile::default()
            },
            self.host_pacing.clone(),
        )
    }
}

/// Outcome of evaluating one target against the policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeDecision {
    /// The target matches an in-scope rule.
    Allowed { matched: String },
    /// The target is explicitly denied.
    Denied { reason: String },
    /// No rule matched and the policy is not fail-closed. Callers that need
    /// strictness treat Pending as Denied when `fail_closed` is true, but the
    /// decision function itself never fabricates a reason.
    Pending,
}

/// Reason [`decide`] records when a fail-closed policy matched no rule at all.
///
/// This is deliberately distinct from an explicit out-of-scope rule. The
/// engagement never named the target either way, but the situations need
/// different words and different fixes: an excluded host is told to stop, while
/// an unmatched one is told the engagement simply does not cover it yet. Callers
/// that need the distinction should use [`ScopeDecision::is_unmatched`] rather
/// than matching on this text.
pub const UNMATCHED_FAIL_CLOSED: &str = "no in-scope rule matched this target";

impl ScopeDecision {
    /// Whether this denial came from a fail-closed policy matching no rule,
    /// rather than from an explicit out-of-scope rule.
    pub fn is_unmatched(&self) -> bool {
        matches!(self, ScopeDecision::Denied { reason } if reason == UNMATCHED_FAIL_CLOSED)
    }
}

/// Extract a canonical hostname from a URL, bare host, `host:port`, or
/// bracketed IPv6 literal. Returns `None` for empty/ambiguous input.
pub fn normalize_host(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    // Use the same authority parsing as network clients: hand-splitting '@',
    // backslashes or IPv6 colons can authorize a different destination.
    let url = if trimmed.contains("://") {
        url::Url::parse(trimmed).ok()?
    } else {
        url::Url::parse(&format!("http://{trimmed}")).ok()?
    };
    let host = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let host = host.strip_suffix('.').unwrap_or(host).to_string();
    if host.is_empty() { None } else { Some(host) }
}

/// Operator-facing warnings about grant shapes that commonly exclude more
/// than the operator intended. A URL-prefix grant (`https://example.com`)
/// covers that exact origin only — every subdomain is fail-closed out,
/// which cost a live wildcard hunt five failed scope checks before the
/// mismatch was identified. A `*.example.com` grant excludes the apex.
/// A bare domain covers apex + subdomains and needs no warning.
pub fn grant_warnings(scope: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    for entry in scope {
        match ScopePattern::parse(entry) {
            Some(ScopePattern::UrlPrefix(prefix)) => {
                if let Some(host) = normalize_host(&prefix) {
                    warnings.push(format!(
                        "scope `{entry}` is a URL-prefix grant: it covers only that exact \
                         origin/path — subdomains of {host} are OUT of scope and will be \
                         refused fail-closed. For a wildcard program re-issue with \
                         `--scope {host}` (apex + subdomains) or `--scope '*.{host}'` \
                         (subdomains only)"
                    ));
                }
            }
            Some(ScopePattern::SubdomainsOf(domain)) => {
                warnings.push(format!(
                    "scope `{entry}` covers subdomains of {domain} only — the apex \
                     {domain} itself is OUT of scope. Add `--scope {domain}` if the \
                     apex is in the program scope"
                ));
            }
            Some(ScopePattern::Host(host)) => {
                warnings.push(format!(
                    "scope `{entry}` is an exact-host grant: only {host} is in scope, \
                     its subdomains and parent domain are OUT"
                ));
            }
            _ => {}
        }
    }
    warnings
}

/// When an unmatched target sits under a host the grant names in a
/// narrower form (URL prefix / exact host / subdomains-only), name the
/// exact mismatch so the operator can re-issue once instead of the agent
/// probing fail-closed repeatedly.
pub fn mismatch_hint(policy: &ScopePolicy, target: &str) -> Option<String> {
    let host = normalize_host(target)?;
    for pattern in &policy.in_scope {
        let (named, form) = match pattern {
            ScopePattern::UrlPrefix(prefix) => (normalize_host(prefix)?, "URL-prefix"),
            ScopePattern::Host(host) => (host.clone(), "exact-host"),
            ScopePattern::SubdomainsOf(domain) if host == *domain => {
                return Some(format!(
                    "the grant is `*.{domain}` (subdomains only), which excludes the apex \
                     {domain}; the operator must add `{domain}` to cover it"
                ));
            }
            _ => continue,
        };
        if host != named && host.ends_with(&format!(".{named}")) {
            return Some(format!(
                "the grant names {named} as a {form} rule, which excludes subdomains \
                 like {host}; if the program scope is a wildcard, the operator must \
                 re-issue the grant with `--scope {named}` or `--scope '*.{named}'` — \
                 do not keep probing subdomains against this grant"
            ));
        }
    }
    None
}

/// Best-effort IP literal parse of a raw target. Prefers a direct parse (which
/// preserves bare IPv6 such as `::1`), then falls back to the normalized host
/// so `http://10.0.0.1/x` and `10.0.0.1:8443` both resolve to the address.
fn target_ip(target: &str) -> Option<IpAddr> {
    let trimmed = target.trim();
    if let Some(candidate) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(ip) = candidate.parse::<IpAddr>()
    {
        return Some(ip);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip);
    }
    normalize_host(trimmed)?.parse::<IpAddr>().ok()
}

/// Evaluate `target` (a URL, host, or IP) against the policy.
pub fn decide(policy: &ScopePolicy, target: &str) -> ScopeDecision {
    let host = normalize_host(target);
    let ip = target_ip(target);

    // Explicit exclusions always win, so a redirect into an excluded host can
    // never be converted into an "allowed" by an overlapping in-scope rule.
    for pattern in &policy.out_of_scope {
        if pattern_matches(pattern, host.as_deref(), ip.as_ref(), target) {
            return ScopeDecision::Denied {
                reason: format!("out-of-scope rule `{}`", pattern.describe()),
            };
        }
    }
    for pattern in &policy.in_scope {
        if pattern_matches(pattern, host.as_deref(), ip.as_ref(), target) {
            return ScopeDecision::Allowed {
                matched: pattern.describe(),
            };
        }
    }
    if policy.fail_closed {
        ScopeDecision::Denied {
            reason: UNMATCHED_FAIL_CLOSED.to_string(),
        }
    } else {
        ScopeDecision::Pending
    }
}

fn pattern_matches(
    pattern: &ScopePattern,
    host: Option<&str>,
    ip: Option<&IpAddr>,
    raw: &str,
) -> bool {
    match pattern {
        ScopePattern::Host(expected) => host == Some(expected.as_str()),
        ScopePattern::Domain(expected) => host
            .map(|h| h == expected || h.ends_with(&format!(".{expected}")))
            .unwrap_or(false),
        ScopePattern::SubdomainsOf(expected) => host
            .map(|h| h.ends_with(&format!(".{expected}")))
            .unwrap_or(false),
        ScopePattern::Ip(expected) => ip == Some(expected),
        ScopePattern::Ipv4Cidr { network, prefix } => {
            if *prefix == 0 {
                return matches!(ip, Some(IpAddr::V4(_)));
            }
            matches!(
                ip,
                Some(IpAddr::V4(v4)) if (u32::from(*v4) >> (32 - *prefix)) == (*network >> (32 - *prefix))
            )
        }
        ScopePattern::UrlPrefix(prefix) => url_prefix_matches(prefix, raw),
    }
}

fn url_prefix_matches(prefix: &str, target: &str) -> bool {
    let (Ok(prefix), Ok(target)) = (url::Url::parse(prefix), url::Url::parse(target)) else {
        return false;
    };
    if prefix.origin() != target.origin()
        || prefix.host_str().is_none()
        || prefix.query().is_some_and(|q| target.query() != Some(q))
    {
        return false;
    }
    // Compare parsed origins before paths, and require a path-segment boundary:
    // /api does not authorize /api-admin, nor example.com.evil or userinfo tricks.
    let path = prefix.path();
    target.path() == path
        || target
            .path()
            .strip_prefix(path)
            .is_some_and(|rest| path.ends_with('/') || rest.starts_with('/'))
}

pub fn parse_ipv4_cidr(input: &str) -> Option<ScopePattern> {
    let (ip, prefix_text) = input.split_once('/')?;
    let prefix: u8 = prefix_text.trim().parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let addr: Ipv4Addr = ip.trim().parse().ok()?;
    // For /0 the network value is irrelevant (every address matches); the
    // mask is not used by matching, but the shift here must not overflow.
    let network = if prefix == 0 {
        u32::from(addr)
    } else {
        u32::from(addr) & (u32::MAX << (32 - prefix))
    };
    Some(ScopePattern::Ipv4Cidr { network, prefix })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_names_rules_mode_and_limits() {
        let p = policy(&["*.example.com"], &["admin.example.com"], true);
        let summary = p.summary();
        assert!(summary.contains("in: *.example.com"), "{summary}");
        // A bare host parses to `Domain` (see `ScopePattern::parse`): only the
        // explicit `host:` / `url:` / CIDR forms produce the other variants.
        assert!(
            summary.contains("out: domain:admin.example.com"),
            "{summary}"
        );
        assert!(summary.contains("fail-closed"), "{summary}");
        assert!(summary.contains("max 10 rps"), "{summary}");
        assert!(summary.contains("max 5 concurrent"), "{summary}");
    }

    #[test]
    fn summary_without_allowlist_says_exclusions_only() {
        let p = policy(&[], &["admin.example.com"], false);
        let summary = p.summary();
        assert!(summary.contains("no allowlist"), "{summary}");
        assert!(summary.contains("unmatched targets allowed"), "{summary}");
        assert!(!summary.contains("fail-closed"), "{summary}");
    }

    #[test]
    fn grant_warnings_name_excluded_subdomains_and_apex() {
        // Regression: an exact-URL grant blocked every subdomain
        // fail-closed with no warning at issue time.
        let warnings = grant_warnings(&["https://example.com".to_string()]);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("subdomains of example.com are OUT"),
            "{}",
            warnings[0]
        );
        assert!(warnings[0].contains("*.example.com"), "{}", warnings[0]);
        let warnings = grant_warnings(&["*.example.com".to_string()]);
        assert!(warnings[0].contains("apex"), "{}", warnings[0]);
        // Bare domain covers apex + subdomains: no warning.
        assert!(grant_warnings(&["example.com".to_string()]).is_empty());
    }

    #[test]
    fn mismatch_hint_names_grant_form_and_fix() {
        let p = policy(&["https://example.com"], &[], true);
        let hint = mismatch_hint(&p, "https://api.example.com/login").unwrap();
        assert!(hint.contains("URL-prefix"), "{hint}");
        assert!(hint.contains("*.example.com"), "{hint}");
        assert!(mismatch_hint(&p, "https://other.test/").is_none());
        let p = policy(&["*.example.com"], &[], true);
        let hint = mismatch_hint(&p, "https://example.com/").unwrap();
        assert!(hint.contains("excludes the apex"), "{hint}");
    }

    #[test]
    fn url_scope_checks_origin_and_normalized_path_boundaries() {
        let p = policy(&["https://example.com/api"], &[], true);
        for target in [
            "https://example.com/api",
            "https://EXAMPLE.com:443/api/v1?x=1",
        ] {
            assert!(
                matches!(decide(&p, target), ScopeDecision::Allowed { .. }),
                "{target}"
            );
        }
        for target in [
            "https://example.com/api-admin",
            "https://example.com/api/../admin",
            "https://example.com/api/%2e%2e/admin",
            "https://example.com.evil/api",
            "https://example.com@evil.test/api",
            "http://example.com/api",
            "https://example.com:8443/api",
        ] {
            assert!(
                matches!(decide(&p, target), ScopeDecision::Denied { .. }),
                "{target}"
            );
        }
        let root = policy(&["https://example.com"], &[], true);
        assert!(matches!(
            decide(&root, "https://example.com.evil/"),
            ScopeDecision::Denied { .. }
        ));
        let trailing = policy(&["https://example.com/api//"], &[], true);
        assert!(matches!(
            decide(&trailing, "https://example.com/api//v1"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&trailing, "https://example.com/api/v1"),
            ScopeDecision::Denied { .. }
        ));
        let websocket = policy(&["wss://example.com/events"], &[], true);
        assert!(matches!(
            decide(&websocket, "wss://example.com/events/owned"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&websocket, "https://example.com/events/owned"),
            ScopeDecision::Denied { .. }
        ));
        let excluded = policy(&["example.com"], &["https://example.com/api"], true);
        assert!(matches!(
            decide(&excluded, "https://example.com/api/private"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn host_normalization_matches_client_authority_parsing() {
        assert_eq!(normalize_host("::1").as_deref(), Some("::1"));
        assert_eq!(normalize_host("[::1]:8443").as_deref(), Some("::1"));
        assert_eq!(
            normalize_host("https://[2001:db8::1]:443/a").as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(
            normalize_host(r"https://evil.test\@example.com/").as_deref(),
            Some("evil.test")
        );
        assert_eq!(normalize_host("https://exam\nple.com/"), None);
        assert_eq!(normalize_host("https://example.com:invalid/"), None);
    }

    fn policy(in_scope: &[&str], out_of_scope: &[&str], enforce: bool) -> ScopePolicy {
        ScopePolicy::from_lists(
            &in_scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &out_of_scope
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
            enforce,
            &[],
            10,
            5,
        )
    }

    #[test]
    fn normalize_host_handles_urls_bare_hosts_and_ports() {
        assert_eq!(
            normalize_host("https://API.Example.com:8443/v1/x").as_deref(),
            Some("api.example.com")
        );
        assert_eq!(
            normalize_host("api.example.com").as_deref(),
            Some("api.example.com")
        );
        assert_eq!(
            normalize_host("example.com.").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("user@example.com/v1").as_deref(),
            Some("example.com")
        );
        assert_eq!(normalize_host("  "), None);
        assert_eq!(normalize_host(""), None);
    }

    #[test]
    fn pattern_parse_covers_all_rule_kinds() {
        assert_eq!(
            ScopePattern::parse("203.0.113.5/24"),
            Some(ScopePattern::Ipv4Cidr {
                network: 0xcb007100,
                prefix: 24
            })
        );
        assert_eq!(
            ScopePattern::parse("203.0.113.5"),
            Some(ScopePattern::Ip(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5))))
        );
        assert_eq!(
            ScopePattern::parse("*.example.com"),
            Some(ScopePattern::SubdomainsOf("example.com".into()))
        );
        assert_eq!(
            ScopePattern::parse("https://example.com/api"),
            Some(ScopePattern::UrlPrefix("https://example.com/api".into()))
        );
        assert_eq!(
            ScopePattern::parse("api.example.com"),
            Some(ScopePattern::Domain("api.example.com".into()))
        );
        // Exact host: `=` is the authoring form, `host:` is the form
        // `describe()` renders, so a described rule re-parses. Both match
        // only that hostname; a bare host stays a Domain.
        assert_eq!(
            ScopePattern::parse("=api.example.com"),
            Some(ScopePattern::Host("api.example.com".into()))
        );
        assert_eq!(
            ScopePattern::parse("host:api.example.com"),
            Some(ScopePattern::Host("api.example.com".into()))
        );
        assert_eq!(
            ScopePattern::parse("HOST:API.Example.COM"),
            Some(ScopePattern::Host("api.example.com".into()))
        );
        assert_eq!(
            ScopePattern::parse("=api.example.com").map(|pattern| pattern.describe()),
            Some("host:api.example.com".to_string())
        );
        assert_eq!(ScopePattern::parse("="), None);
        assert_eq!(ScopePattern::parse("host:"), None);
        assert_eq!(ScopePattern::parse(""), None);
    }

    #[test]
    fn pattern_parse_refuses_widening_forms() {
        // Port/path/userinfo would be stripped by host extraction and
        // silently widen the rule to the whole domain; an IPv6 CIDR
        // would collapse to one address. All refused (Pass A).
        for bad in [
            "example.com/api",
            "example.com:8080",
            "user@example.com",
            "2001:db8::/32",
            "[2001:db8::]/32",
            "*",
            "*.example.com:8080",
            "*.example.com/api",
            "=api.example.com:8443",
            "host:api.example.com/v1",
            "203.0.113.0/33",
        ] {
            assert_eq!(ScopePattern::parse(bad), None, "{bad} must be refused");
        }
        // Bracketed IPv6 literal stays an exact address rule.
        assert!(ScopePattern::parse("[2001:db8::1]").is_some());
        assert!(ScopePattern::parse("2001:db8::1").is_some());
    }

    #[test]
    fn exact_host_rule_matches_only_that_hostname() {
        let p = policy(&["=api.example.com"], &[], true);
        assert_eq!(
            decide(&p, "api.example.com"),
            ScopeDecision::Allowed {
                matched: "host:api.example.com".into()
            }
        );
        assert!(matches!(
            decide(&p, "example.com"),
            ScopeDecision::Denied { .. }
        ));
        assert!(matches!(
            decide(&p, "x.api.example.com"),
            ScopeDecision::Denied { .. }
        ));
        // The `host:` spelling is the same rule.
        let p = policy(&["host:api.example.com"], &[], true);
        assert!(matches!(
            decide(&p, "api.example.com"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "x.api.example.com"),
            ScopeDecision::Denied { .. }
        ));
        // An exact-host exclusion carves one host out of a domain rule.
        let p = policy(&["example.com"], &["host:api.example.com"], true);
        assert!(matches!(
            decide(&p, "api.example.com"),
            ScopeDecision::Denied { .. }
        ));
        assert!(matches!(
            decide(&p, "www.example.com"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn domain_rule_matches_apex_and_subdomains() {
        let p = policy(&["example.com"], &[], true);
        assert_eq!(
            decide(&p, "https://example.com/x"),
            ScopeDecision::Allowed {
                matched: "domain:example.com".into()
            }
        );
        assert!(matches!(
            decide(&p, "api.example.com"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn wildcard_rule_does_not_match_apex() {
        let p = policy(&["*.example.com"], &[], true);
        assert!(matches!(
            decide(&p, "api.example.com"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "example.com"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn out_of_scope_overrides_in_scope() {
        let p = policy(&["example.com"], &["admin.example.com"], true);
        assert!(matches!(
            decide(&p, "admin.example.com"),
            ScopeDecision::Denied { .. }
        ));
        assert!(matches!(
            decide(&p, "example.com"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn fail_closed_blocks_unmatched_targets() {
        let p = policy(&["example.com"], &[], true);
        assert!(matches!(
            decide(&p, "evil.com"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn non_enforcing_policy_returns_pending_for_unmatched() {
        let p = policy(&["example.com"], &[], false);
        assert_eq!(decide(&p, "evil.com"), ScopeDecision::Pending);
        // Out-of-scope still enforced even when not fail-closed.
        let p2 = policy(&[], &["forbidden.com"], false);
        assert!(matches!(
            decide(&p2, "forbidden.com"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn no_allowlist_never_fails_closed() {
        // enroll=true with zero in-scope rules must NOT deny everything.
        let p = policy(&[], &[], true);
        assert_eq!(decide(&p, "anything.test"), ScopeDecision::Pending);
    }

    #[test]
    fn pacing_profile_prefers_per_host_then_policy_rate_then_default() {
        let policy = policy(&["example.com"], &[], true).with_host_pacing(
            [(
                "api.example.com".to_string(),
                HostPacingProfile::new(2, 3).unwrap(),
            )]
            .into_iter()
            .collect(),
        );
        // The test `policy()` helper builds with max_rate_rps = 10.
        assert_eq!(
            policy.pacing_profile_for("API.Example.COM."),
            HostPacingProfile::new(2, 3).unwrap()
        );
        assert_eq!(
            policy.pacing_profile_for("other.example.com"),
            HostPacingProfile::new(10, 1).unwrap()
        );
        let unrated = ScopePolicy::from_lists(&["example.com".to_string()], &[], true, &[], 0, 5);
        assert_eq!(
            unrated.pacing_profile_for("other.example.com"),
            HostPacingProfile::default()
        );
    }

    #[test]
    fn ip_and_cidr_rules_match() {
        let p = policy(&["203.0.113.0/24"], &[], true);
        assert!(matches!(
            decide(&p, "203.0.113.9"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "203.0.114.9"),
            ScopeDecision::Denied { .. }
        ));

        let p = policy(&["10.0.0.1"], &[], true);
        assert!(matches!(
            decide(&p, "http://10.0.0.1/x"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "10.0.0.1:8443"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "http://[2001:db8::1]/x"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn url_prefix_restricts_path() {
        let p = policy(&["https://example.com/api"], &[], true);
        assert!(matches!(
            decide(&p, "https://example.com/api/v1/users"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "https://example.com/admin"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn ipv4_cidr_prefix_zero_matches_all_v4() {
        let p = policy(&["0.0.0.0/0"], &[], true);
        assert!(matches!(
            decide(&p, "203.0.113.5"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "8.8.8.8"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn ipv4_cidr_high_prefix_does_not_overflow_or_widen() {
        // /32 is one specific address; /31 covers exactly two adjacent /24s.
        let p = policy(&["192.0.2.7/32"], &[], true);
        assert!(matches!(
            decide(&p, "192.0.2.7"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "192.0.2.8"),
            ScopeDecision::Denied { .. }
        ));

        let p = policy(&["192.0.2.8/31"], &[], true);
        assert!(matches!(
            decide(&p, "192.0.2.8"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "192.0.2.9"),
            ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            decide(&p, "192.0.2.10"),
            ScopeDecision::Denied { .. }
        ));
    }

    #[test]
    fn ip_rule_matches_ipv6_url() {
        let p = policy(&["2001:db8::1"], &[], true);
        assert!(matches!(
            decide(&p, "http://[2001:db8::1]/x"),
            ScopeDecision::Allowed { .. }
        ));
    }
}
