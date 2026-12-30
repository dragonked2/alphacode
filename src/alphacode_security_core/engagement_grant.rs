//! Operator authorization for an in-session engagement.
//!
//! ## The gap this closes
//!
//! The scope gate is deliberately unforgeable from the model side:
//! `investigation start` with `in_scope: ["0.0.0.0/0"]` can neither create nor
//! widen a policy. The consequence was that a session which the operator had
//! authorized *in conversation* had no way to say so. The only channels were a
//! CLI target at process start, an environment variable, or a restored
//! engagement — so a hunt begun from a bare `alphacode` session could not install
//! scope at all, and the operator was told to restart with a flag.
//!
//! Refusing outright is the wrong failure: the operator did authorize, they just
//! had no channel to say it in. This module is that channel, and it is
//! deliberately *not* reachable from tool input.
//!
//! ## The two channels
//!
//! 1. **A token file the agent tools refuse to touch.**
//!    `~/.alphacode/engagement.token` (mode 0600; `$ALPHACODE_HOME` may
//!    relocate it) is written by `alphacode bugbounty --print-token` and read
//!    here. That refusal is mechanical, not prose, and it is specific to
//!    this file — individual files under `~/.alphacode` are otherwise
//!    legitimately edited, and an earlier version of this comment wrongly
//!    claimed the whole directory was protected while the model could in
//!    fact read or overwrite the grant and authorize itself. The layers
//!    now are: the registry gate refuses path-bearing tool arguments
//!    naming the grant (`tool::scope::operator_grant_refusal`), the file
//!    tools refuse it in `resolve_path_guarded` and never return it from
//!    the read resolver, and the bash command-risk gate refuses commands
//!    naming the file or invoking `alphacode bugbounty --print-token`
//!    (which would mint a fresh grant and print its token). The operator
//!    running that CLI in their own terminal passes through none of
//!    these gates and is unaffected.
//! 2. **The token itself, handed to the agent by the operator** and
//!    supplied as the `engagement_token` argument to
//!    `investigation action=authorize`, where it must match the installed
//!    grant (compared in constant time).
//!
//! Both carry the operator's intent because both originate on the
//! operator's own command line. The honest limit: the agent runs as the
//! same OS user, so this is defense in depth against the tool surface,
//! not a sandbox — a program name computed at runtime or other arbitrary
//! code execution outside the recognised forms is not statically
//! decidable, and no claim stronger than that is made here.
//!
//! ## Why the token binds the scope
//!
//! A token that authorized "whatever the model asks for" would be a permission
//! with no content: the model could present the operator's token alongside a
//! scope the operator never saw. Instead the grant file records the exact scope
//! (in-scope rules, exclusions, rate, concurrency) it authorizes, and a request
//! is accepted only when the requested policy is a *subset* of the granted one.
//! Widening a granted engagement therefore requires a new token, which requires
//! the operator.
//!
//! ## What is still model-supplied
//!
//! Everything in the *request* — which hosts to test. That is the same
//! relationship the CLI target flow has: the operator says "you may test
//! example.com", the model chooses which endpoints inside it. The grant decides
//! what "inside it" means, and it is checked mechanically.

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::scope_gate::{ScopeDecision, ScopePattern, ScopePolicy, normalize_host};

/// File the operator writes an engagement grant into. Kept in sync with
/// `alphacode_command_risk::paths::ENGAGEMENT_GRANT_FILE_NAME`, which is
/// how the agent tool layers recognise (and refuse) this file.
pub const GRANT_FILE_NAME: &str = "engagement.token";

/// A recorded operator grant: what was authorized, when, and for how long.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngagementGrant {
    /// Random token the operator also holds. Its only job is to prove the
    /// request crossed an operator channel rather than being invented; it is
    /// compared in constant time (see [`token_matches`]), never logged.
    pub token: String,
    /// Human-readable description of the operator channel that issued it.
    pub issued_by: String,
    /// RFC 3339 instant the grant was issued.
    pub issued_at: String,
    /// Instant after which the grant is void. Grants expire because an
    /// authorization to test a host is not a permanent property of the machine.
    pub expires_at: String,
    /// In-scope rules this grant authorizes.
    pub in_scope: Vec<String>,
    /// Explicit exclusions. Always applied, and cannot be cancelled by a request.
    pub out_of_scope: Vec<String>,
    /// Maximum requests per second the operator allowed.
    pub max_rate_rps: u32,
    /// Maximum concurrent network operations the operator allowed.
    pub max_concurrent: u32,
}

impl EngagementGrant {
    /// Issue a grant for `in_scope`, valid for `validity_secs`.
    ///
    /// `token` is generated by the caller from a CSPRNG; this constructor does
    /// not invent entropy, so a test can pass a fixed value and production code
    /// cannot accidentally ship a predictable one.
    pub fn issue(
        token: String,
        issued_by: impl Into<String>,
        in_scope: &[String],
        out_of_scope: &[String],
        max_rate_rps: u32,
        max_concurrent: u32,
        validity_secs: i64,
    ) -> Result<Self> {
        ensure!(!token.trim().is_empty(), "grant token must not be empty");
        let rules: Vec<String> = in_scope
            .iter()
            .map(|rule| rule.trim().to_string())
            .filter(|rule| !rule.is_empty())
            .collect();
        ensure!(
            !rules.is_empty(),
            "a grant must name at least one in-scope rule; authorizing nothing is not a grant"
        );
        // Every rule must parse, or the grant would silently authorize less than
        // the operator wrote and the operator would see a policy that is not the
        // one they typed.
        for rule in &rules {
            ensure!(
                ScopePattern::parse(rule).is_some(),
                "in-scope rule `{rule}` is not a host, domain, IP, CIDR or URL"
            );
        }
        // Exclusions get the same parse check: a typo'd --exclude used
        // to be stored raw and silently dropped by the policy builder,
        // so the operator believed a host was excluded when it was not.
        let exclusions: Vec<String> = out_of_scope
            .iter()
            .map(|rule| rule.trim().to_string())
            .filter(|rule| !rule.is_empty())
            .collect();
        for rule in &exclusions {
            ensure!(
                ScopePattern::parse(rule).is_some(),
                "out-of-scope rule `{rule}` is not a host, domain, IP, CIDR or URL"
            );
        }
        let now = chrono::Utc::now();
        Ok(Self {
            token: token.trim().to_string(),
            issued_by: issued_by.into(),
            issued_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::seconds(validity_secs.max(60))).to_rfc3339(),
            in_scope: rules,
            out_of_scope: exclusions,
            max_rate_rps,
            max_concurrent,
        })
    }

    /// Whether the grant is still valid at `now`.
    pub fn is_live_at(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        chrono::DateTime::parse_from_rfc3339(&self.expires_at)
            .map(|expires| expires.with_timezone(&chrono::Utc) > now)
            .unwrap_or(false)
    }

    /// Build the policy this grant authorizes.
    pub fn policy(&self, enforce: bool) -> ScopePolicy {
        ScopePolicy::from_lists(
            &self.in_scope,
            &self.out_of_scope,
            enforce,
            &[],
            self.max_rate_rps,
            self.max_concurrent,
        )
    }

    /// One-line description safe to show the model: rules, expiry, channel — and
    /// never the token itself.
    pub fn describe(&self) -> String {
        format!(
            "operator grant via {} ({} in-scope rule(s), expires {})",
            self.issued_by,
            self.in_scope.len(),
            self.expires_at
        )
    }
}

/// Why a requested scope was not authorized.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantRefusal {
    /// No grant file exists, and no token was supplied.
    NoGrant { path: String },
    /// The grant exists but has expired.
    Expired { expires_at: String },
    /// The supplied token does not match the one on file.
    TokenMismatch,
    /// The requested rule is outside what the grant covers.
    OutsideGrant { rule: String, reason: String },
    /// The requested pacing exceeds what the operator allowed.
    PacingExceedsGrant { requested: u32, granted: u32 },
    /// The grant could not be read or parsed.
    Unreadable { detail: String },
}

impl GrantRefusal {
    /// Message for the model, phrased as the specific missing operator action.
    pub fn message(&self) -> String {
        match self {
            Self::NoGrant { path } => format!(
                "no operator grant is installed, so this session has no authorization to \
                 install. Ask the operator to run `alphacode bugbounty --print-token \
                 --scope <host>` (which writes {path}) or to pass \
                 `--engagement-token <token>`. Until then, continue with offline analysis; \
                 no in-scope policy can be created from tool input."
            ),
            Self::Expired { expires_at } => format!(
                "the operator grant expired at {expires_at}. Ask the operator to issue a new \
                 one with `alphacode bugbounty --print-token`."
            ),
            Self::TokenMismatch => "the supplied engagement token does not match the installed \
                 grant. Tokens are operator-issued; do not guess or retry one."
                .to_string(),
            Self::OutsideGrant { rule, reason } => format!(
                "`{rule}` is not authorized by the operator grant: {reason}. The grant covers \
                 only the hosts it names; ask the operator for a new grant to extend it."
            ),
            Self::PacingExceedsGrant { requested, granted } => format!(
                "the requested pacing ({requested} per second) exceeds the operator grant \
                 ({granted} per second). Pacing is part of the authorization, not a \
                 preference."
            ),
            Self::Unreadable { detail } => format!(
                "the operator grant could not be read: {detail}. Ask the operator to reissue it \
                 with `alphacode bugbounty --print-token`."
            ),
        }
    }
}

/// Path of the grant file, if a home directory can be resolved.
pub fn grant_path() -> Option<PathBuf> {
    crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join(GRANT_FILE_NAME))
}

/// Read the installed grant, if any.
pub fn read_installed() -> Option<Result<EngagementGrant, GrantRefusal>> {
    let path = grant_path()?;
    if !path.exists() {
        return None;
    }
    Some(read_from(&path))
}

/// Read a grant from an explicit path.
pub fn read_from(path: &Path) -> Result<EngagementGrant, GrantRefusal> {
    let text = std::fs::read_to_string(path).map_err(|error| GrantRefusal::Unreadable {
        detail: format!("{}: {error}", path.display()),
    })?;
    serde_json::from_str(&text).map_err(|error| GrantRefusal::Unreadable {
        detail: format!("{}: {error}", path.display()),
    })
}

/// Write a grant to `path` and restrict it to the owner.
///
/// The caller is expected to have printed the token to the operator's own
/// terminal; this function only records it.
pub fn write_to(path: &Path, grant: &EngagementGrant) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let serialized = serde_json::to_vec_pretty(grant)?;
    // Create with owner-only permissions from the first byte rather than
    // widening and then narrowing: a window where the token is world-readable is
    // still a leaked token.
    write_private(path, &serialized)?;
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("could not create {}", path.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
            .with_context(|| format!("could not write {}", path.display()))?;
        // Best effort on Windows: an inherited ACL is still better than nothing,
        // and the token is the only sensitive value in the file.
        let _ = crate::platform::set_permissions_owner_only(path);
        Ok(())
    }
}

/// Constant-time token comparison.
///
/// The token is the whole operator-channel proof, so its comparison must
/// not leak how much of a guess was right through timing. Every byte of
/// the longer input is examined and differences are accumulated rather
/// than returned early; the length difference is folded in the same way.
/// (Length itself is not secret — issued tokens have a fixed shape.)
pub fn token_matches(supplied: &str, expected: &str) -> bool {
    let supplied = supplied.as_bytes();
    let expected = expected.as_bytes();
    let mut diff = supplied.len() ^ expected.len();
    for index in 0..supplied.len().max(expected.len()) {
        let a = supplied.get(index).copied().unwrap_or(0);
        let b = expected.get(index).copied().unwrap_or(0);
        diff |= usize::from(a ^ b);
    }
    diff == 0
}

/// A concrete target that `pattern` authorizes, used only to check the
/// grant's exclusions after containment has been decided properly by
/// [`pattern_contains`]. Probing a representative target must never be
/// the containment test itself: a granted `10.0.0.0/24` contains the
/// network address of a requested `10.0.0.0/16`, so the probe said
/// "covered" while the request widened the grant 256-fold. The same
/// shape hid domain widening (`*.example.com` + a synthetic child probe
/// cannot see that a requested `example.com` also claims the apex).
fn representative_target(pattern: &ScopePattern) -> Option<String> {
    match pattern {
        ScopePattern::Host(host) => Some(host.clone()),
        ScopePattern::Domain(domain) => Some(domain.clone()),
        ScopePattern::SubdomainsOf(domain) => Some(format!("scope-check.{domain}")),
        ScopePattern::Ip(ip) => Some(ip.to_string()),
        ScopePattern::Ipv4Cidr { network, .. } => {
            Some(std::net::Ipv4Addr::from(*network).to_string())
        }
        // A URL prefix is probed by the prefix itself: the matcher compares
        // origin *and* path at a segment boundary, so a bare host would not
        // produce a decision at all.
        ScopePattern::UrlPrefix(prefix) => Some(prefix.clone()),
    }
}

/// Hostname comparison form: lowercase, no trailing dot. Patterns are
/// mostly normalized at parse time, but `*.example.com.` keeps its dot,
/// and containment must not depend on that spelling detail.
fn normalized_name(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Whether `name` is `domain` itself or a subdomain of it.
fn name_within_domain(name: &str, domain: &str) -> bool {
    let name = normalized_name(name);
    let domain = normalized_name(domain);
    name == domain || name.ends_with(&format!(".{domain}"))
}

/// Whether `name` is a strict subdomain of `domain` (not the apex).
fn name_below_domain(name: &str, domain: &str) -> bool {
    let name = normalized_name(name);
    let domain = normalized_name(domain);
    name != domain && name.ends_with(&format!(".{domain}"))
}

/// Whether an IPv4 address lies inside a CIDR.
fn ipv4_in_cidr(address: u32, network: u32, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let shift = 32 - u32::from(prefix);
    (address >> shift) == (network >> shift)
}

/// Whether the host a URL prefix restricts satisfies `check`. The host is
/// extracted with the same normalization the gate uses, so userinfo,
/// ports and case cannot disguise it.
fn url_host_satisfies(prefix: &str, check: impl Fn(&str) -> bool) -> bool {
    normalize_host(prefix).is_some_and(|host| check(&host))
}

/// Whether a requested URL prefix is contained in a granted one: same
/// origin, path equal or below it at a segment boundary (mirroring the
/// gate's matcher, so `/api` does not contain `/api-admin`), and any
/// query the grant pins must be pinned identically by the request.
fn url_prefix_contains(granted: &str, requested: &str) -> bool {
    let (Ok(granted), Ok(requested)) = (url::Url::parse(granted), url::Url::parse(requested))
    else {
        return false;
    };
    if granted.origin() != requested.origin()
        || granted.host_str().is_none()
        || granted
            .query()
            .is_some_and(|query| requested.query() != Some(query))
    {
        return false;
    }
    let granted_path = granted.path();
    requested.path() == granted_path
        || requested
            .path()
            .strip_prefix(granted_path)
            .is_some_and(|rest| granted_path.ends_with('/') || rest.starts_with('/'))
}

/// Whether every target `requested` matches is also matched by `granted`
/// — true subset containment, decided from the patterns themselves.
///
/// This replaces representative probing, which credited a requested rule
/// with only its narrowest target and so let a granted `/24` "cover" a
/// requested `/16`, a granted `*.example.com` cover a requested
/// `example.com` apex claim via a synthetic child, and so on. Where
/// containment is undecidable from the patterns (a hostname under an IP
/// grant, an IP under a domain grant — resolution could land anywhere),
/// the answer is `false`: fail closed, and the operator re-issues in a
/// form that decides it. A request covered only by the *union* of
/// several granted rules (two `/25`s making a `/24`) is likewise
/// refused; single-rule containment is the decidable, auditable claim.
pub fn pattern_contains(granted: &ScopePattern, requested: &ScopePattern) -> bool {
    use ScopePattern::{Domain, Host, Ip, Ipv4Cidr, SubdomainsOf, UrlPrefix};
    match (granted, requested) {
        // Domain(d): apex and all subdomains.
        (Domain(domain), Domain(requested) | SubdomainsOf(requested)) => {
            name_within_domain(requested, domain)
        }
        (Domain(domain), Host(host)) => name_within_domain(host, domain),
        (Domain(domain), UrlPrefix(prefix)) => {
            url_host_satisfies(prefix, |host| name_within_domain(host, domain))
        }
        // SubdomainsOf(d): strict subdomains only; the apex is not granted.
        // A requested Domain(r) with r strictly below d claims r and below,
        // all of which are strict subdomains of d.
        (SubdomainsOf(domain), Domain(requested)) => name_below_domain(requested, domain),
        (SubdomainsOf(domain), SubdomainsOf(requested)) => name_within_domain(requested, domain),
        (SubdomainsOf(domain), Host(host)) => name_below_domain(host, domain),
        (SubdomainsOf(domain), UrlPrefix(prefix)) => {
            url_host_satisfies(prefix, |host| name_below_domain(host, domain))
        }
        // Host(h): that hostname alone; a URL prefix on it is narrower.
        (Host(host), Host(requested)) => normalized_name(host) == normalized_name(requested),
        (Host(host), UrlPrefix(prefix)) => url_host_satisfies(prefix, |url_host| {
            normalized_name(url_host) == normalized_name(host)
        }),
        // Ip(ip): that address alone; a /32 naming it, or a URL prefix on
        // it, is the same or narrower.
        (Ip(granted), Ip(requested)) => granted == requested,
        (
            Ip(std::net::IpAddr::V4(granted)),
            Ipv4Cidr {
                network,
                prefix: 32,
            },
        ) => u32::from(*granted) == *network,
        (Ip(granted), UrlPrefix(prefix)) => url_host_satisfies(prefix, |host| {
            host.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip == *granted)
        }),
        // Ipv4Cidr: prefix at least as long, and the requested network
        // inside the granted one. This is the check probing could not do.
        (
            Ipv4Cidr { network, prefix },
            Ipv4Cidr {
                network: requested_network,
                prefix: requested_prefix,
            },
        ) => requested_prefix >= prefix && ipv4_in_cidr(*requested_network, *network, *prefix),
        (Ipv4Cidr { network, prefix }, Ip(std::net::IpAddr::V4(requested))) => {
            ipv4_in_cidr(u32::from(*requested), *network, *prefix)
        }
        (Ipv4Cidr { network, prefix }, UrlPrefix(prefix_url)) => {
            url_host_satisfies(prefix_url, |host| {
                host.parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ipv4_in_cidr(u32::from(ip), *network, *prefix))
            })
        }
        // UrlPrefix: only a narrower URL prefix is contained; any
        // host/domain/IP rule claims paths the grant never authorized.
        (UrlPrefix(granted), UrlPrefix(requested)) => url_prefix_contains(granted, requested),
        _ => false,
    }
}

/// Decide whether `requested` is authorized by `grant`.
///
/// A request is authorized when every requested in-scope rule is
/// contained in a granted rule ([`pattern_contains`]) and is not named
/// by a grant exclusion — a grant for `example.com` covers a request
/// for `api.example.com`, a grant for `api.example.com` does not cover
/// a request for `example.com`, and a granted `/24` does not cover a
/// requested `/16`.
pub fn authorize(
    grant: &EngagementGrant,
    requested_in_scope: &[String],
    requested_rate: u32,
    requested_concurrency: u32,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<ScopePolicy, GrantRefusal> {
    if !grant.is_live_at(now) {
        return Err(GrantRefusal::Expired {
            expires_at: grant.expires_at.clone(),
        });
    }
    // Pacing is part of the authorization: an operator who allowed 2 requests per
    // second did not allow 200, and concurrency is what turns a rate limit into a
    // target outage.
    let granted_rate = grant.max_rate_rps;
    if granted_rate != 0 && requested_rate > granted_rate {
        return Err(GrantRefusal::PacingExceedsGrant {
            requested: requested_rate,
            granted: granted_rate,
        });
    }
    let granted_concurrency = grant.max_concurrent;
    if granted_concurrency != 0 && requested_concurrency > granted_concurrency {
        return Err(GrantRefusal::PacingExceedsGrant {
            requested: requested_concurrency,
            granted: granted_concurrency,
        });
    }

    let granted_policy = grant.policy(true);
    let rules: Vec<String> = if requested_in_scope.is_empty() {
        // No narrowing requested: the grant itself is the scope.
        grant.in_scope.clone()
    } else {
        requested_in_scope
            .iter()
            .map(|rule| rule.trim().to_string())
            .filter(|rule| !rule.is_empty())
            .collect()
    };
    // Every requested rule must be resolvable and contained in a granted
    // rule. Containment is decided from the patterns (see
    // `pattern_contains`), never by probing a representative target: the
    // probe for a requested `10.0.0.0/16` is its network address, which a
    // granted `10.0.0.0/24` contains, so probing authorized a 256-fold
    // widening of the grant.
    for rule in &rules {
        let Some(pattern) = ScopePattern::parse(rule) else {
            return Err(GrantRefusal::OutsideGrant {
                rule: rule.clone(),
                reason: "not a host, domain, IP, CIDR or URL".to_string(),
            });
        };
        if !granted_policy
            .in_scope
            .iter()
            .any(|granted| pattern_contains(granted, &pattern))
        {
            return Err(GrantRefusal::OutsideGrant {
                rule: rule.clone(),
                reason: "not contained in any granted in-scope rule; a request may \
                         narrow the grant but never widen it"
                    .to_string(),
            });
        }
        // Exclusions still win over a contained request that names the
        // excluded target itself: authorizing it would report success
        // for a policy that then refuses every probe. The representative
        // probe is sound for this narrower question — it asks only
        // whether an explicit exclusion matches, and the installed
        // policy carries the exclusions regardless, so a request that
        // merely overlaps an exclusion (domain granted, one subdomain
        // excluded) stays authorized with the exclusion enforced.
        if let Some(probe) = representative_target(&pattern)
            && let ScopeDecision::Denied { reason } =
                crate::alphacode_security_core::scope_gate::decide(&granted_policy, &probe)
            && reason.starts_with("out-of-scope rule")
        {
            return Err(GrantRefusal::OutsideGrant {
                rule: rule.clone(),
                reason,
            });
        }
    }

    // The narrowed policy keeps the grant's exclusions and pacing floors: a
    // request may reduce what it tests, never what it is forbidden to touch.
    let mut policy = ScopePolicy::from_lists(
        &rules,
        &grant.out_of_scope,
        true,
        &[],
        if requested_rate == 0 {
            granted_rate
        } else {
            requested_rate.min(granted_rate.max(requested_rate))
        },
        if requested_concurrency == 0 {
            granted_concurrency
        } else {
            requested_concurrency.min(granted_concurrency.max(requested_concurrency))
        },
    );
    // Exclusions from the grant are applied even if the request did not repeat
    // them; the operator's "do not touch" cannot be dropped by omission.
    for rule in &grant.out_of_scope {
        if let Some(pattern) = ScopePattern::parse(rule)
            && !policy.out_of_scope.contains(&pattern)
        {
            policy.out_of_scope.push(pattern);
        }
    }
    Ok(policy)
}

/// New token value from the platform CSPRNG.
pub fn fresh_token() -> String {
    use rand::RngCore as _;
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    format!("eng_{}", hex::encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(scope: &[&str]) -> EngagementGrant {
        EngagementGrant::issue(
            "eng_testtoken".to_string(),
            "test",
            &scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &[],
            2,
            4,
            3600,
        )
        .expect("grant")
    }

    #[test]
    fn a_grant_requires_at_least_one_scope_rule() {
        let error = EngagementGrant::issue("t".to_string(), "test", &[], &[], 1, 1, 60)
            .expect_err("empty grant must be refused");
        assert!(error.to_string().contains("at least one in-scope rule"));
    }

    #[test]
    fn an_unparseable_rule_cannot_be_silently_dropped() {
        // If a bad rule were dropped, the operator would see a policy narrower
        // than the one they typed and never learn it.
        let error = EngagementGrant::issue(
            "t".to_string(),
            "test",
            &["   ".to_string(), "not a host!".to_string()],
            &[],
            1,
            1,
            60,
        );
        // Whitespace-only rules are filtered, so the error must be about the
        // remaining malformed rule, not about emptiness.
        assert!(error.is_err(), "malformed rule must not be accepted");
    }

    #[test]
    fn a_request_inside_the_grant_is_authorized() {
        let grant = grant(&["example.com"]);
        let now = chrono::Utc::now();
        let policy = authorize(&grant, &["api.example.com".to_string()], 1, 2, now)
            .expect("subdomain of a granted domain is inside the grant");
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "api.example.com"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn a_request_outside_the_grant_is_refused() {
        let grant = grant(&["example.com"]);
        let now = chrono::Utc::now();
        let refusal = authorize(&grant, &["other.test".to_string()], 1, 1, now)
            .expect_err("outside grant must be refused");
        assert!(
            matches!(refusal, GrantRefusal::OutsideGrant { .. }),
            "{refusal:?}"
        );
        assert!(refusal.message().contains("not authorized"));
    }

    #[test]
    fn a_wildcard_grant_covers_a_subdomain_rule() {
        // `*.example.com` grants subdomains, so a request for one of them is
        // inside the grant. Probing the apex instead would have made every
        // legitimate wildcard request look out of grant.
        let grant = grant(&["*.example.com"]);
        let now = chrono::Utc::now();
        let policy = authorize(&grant, &["api.example.com".to_string()], 1, 1, now)
            .expect("subdomain of a wildcard grant is authorized");
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "api.example.com"),
            ScopeDecision::Allowed { .. }
        ));
    }

    #[test]
    fn a_grant_with_a_url_prefix_and_a_cidr_still_authorizes() {
        // These rule forms have their own representations; a coverage probe that
        // used the display string rejected all of them.
        let grant = grant(&["https://app.example.com/api", "203.0.113.0/24"]);
        let now = chrono::Utc::now();
        authorize(
            &grant,
            &["https://app.example.com/api".to_string()],
            1,
            1,
            now,
        )
        .expect("url prefix inside the grant");
        authorize(&grant, &["203.0.113.7".to_string()], 1, 1, now)
            .expect("address inside the granted cidr");
    }

    #[test]
    fn a_narrow_grant_does_not_cover_its_parent_domain() {
        // `api.example.com` granted does not authorize `example.com`: the request
        // would test hosts the operator never named.
        let grant = grant(&["api.example.com"]);
        let now = chrono::Utc::now();
        let refusal = authorize(&grant, &["example.com".to_string()], 1, 1, now)
            .expect_err("grant is narrower than the request");
        assert!(
            matches!(refusal, GrantRefusal::OutsideGrant { .. }),
            "{refusal:?}"
        );
    }

    #[test]
    fn pacing_above_the_grant_is_refused() {
        let grant = grant(&["example.com"]);
        let now = chrono::Utc::now();
        let refusal = authorize(&grant, &["example.com".to_string()], 50, 1, now)
            .expect_err("rate above the grant must be refused");
        match refusal {
            GrantRefusal::PacingExceedsGrant { requested, granted } => {
                assert_eq!(requested, 50);
                assert_eq!(granted, 2);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_expired_grant_is_refused() {
        let grant = grant(&["example.com"]);
        let future = chrono::Utc::now() + chrono::Duration::seconds(7200);
        let refusal = authorize(&grant, &["example.com".to_string()], 1, 1, future)
            .expect_err("expired grant must be refused");
        assert!(
            matches!(refusal, GrantRefusal::Expired { .. }),
            "{refusal:?}"
        );
    }

    #[test]
    fn a_request_may_narrow_the_grant_but_not_widen_it() {
        let grant = grant(&["example.com", "other.test"]);
        let now = chrono::Utc::now();
        let policy = authorize(&grant, &["example.com".to_string()], 1, 1, now)
            .expect("subset of a grant is authorized");
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "other.test"),
            ScopeDecision::Denied { .. } | ScopeDecision::Pending
        ));
    }

    #[test]
    fn grant_exclusions_survive_a_narrowing_request() {
        let mut grant = grant(&["example.com"]);
        grant.out_of_scope = vec!["billing.example.com".to_string()];
        let now = chrono::Utc::now();
        // The request does not repeat the exclusion; it must still apply.
        let policy = authorize(&grant, &["example.com".to_string()], 1, 1, now)
            .expect("narrowing within a grant");
        assert!(
            matches!(
                crate::alphacode_security_core::scope_gate::decide(&policy, "billing.example.com"),
                ScopeDecision::Denied { .. }
            ),
            "operator exclusion was dropped by omission"
        );
    }

    #[test]
    fn the_documented_grant_never_contains_the_token() {
        let grant = grant(&["example.com"]);
        let described = grant.describe();
        assert!(!described.contains("eng_testtoken"), "{described}");
        assert!(described.contains("expires"));
    }

    #[test]
    fn a_grant_round_trips_through_the_private_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GRANT_FILE_NAME);
        let grant = grant(&["example.com"]);
        write_to(&path, &grant).unwrap();
        let read = read_from(&path).expect("grant reads back");
        assert_eq!(read, grant);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "grant file must be owner-only, got {mode:o}");
        }
    }

    #[test]
    fn a_missing_file_reports_the_operator_action() {
        let dir = tempfile::tempdir().unwrap();
        let refusal = read_from(&dir.path().join("absent.json"))
            .expect_err("missing file must not read as a grant");
        assert!(matches!(refusal, GrantRefusal::Unreadable { .. }));
    }

    fn authorize_ok(granted: &[&str], requested: &str) -> bool {
        let grant = grant(granted);
        authorize(&grant, &[requested.to_string()], 1, 1, chrono::Utc::now()).is_ok()
    }

    #[test]
    fn a_narrow_cidr_grant_does_not_cover_a_wider_cidr_request() {
        // The probing bug: the requested /16's network address lies
        // inside the granted /24, so representative probing authorized
        // a 256-fold widening. Containment must refuse it.
        assert!(!authorize_ok(&["10.0.0.0/24"], "10.0.0.0/16"));
        assert!(!authorize_ok(&["10.0.0.0/24"], "10.0.0.0/23"));
        assert!(!authorize_ok(&["10.0.0.0/24"], "10.0.1.0/24"));
        assert!(!authorize_ok(&["10.0.0.0/24"], "0.0.0.0/0"));
    }

    #[test]
    fn a_wide_cidr_grant_covers_narrower_cidr_and_ip_requests() {
        assert!(authorize_ok(&["10.0.0.0/16"], "10.0.0.0/24"));
        assert!(authorize_ok(&["10.0.0.0/16"], "10.0.5.0/24"));
        assert!(authorize_ok(&["10.0.0.0/24"], "10.0.0.0/24"));
        assert!(authorize_ok(&["10.0.0.0/24"], "10.0.0.7"));
        assert!(authorize_ok(&["10.0.0.0/24"], "10.0.0.7/32"));
        assert!(!authorize_ok(&["10.0.0.0/24"], "10.0.1.7"));
        assert!(authorize_ok(&["0.0.0.0/0"], "203.0.113.0/24"));
    }

    #[test]
    fn domain_containment_respects_apex_and_subdomain_rules() {
        // Domain grant: apex + subdomains, narrower domains and hosts.
        assert!(authorize_ok(&["example.com"], "example.com"));
        assert!(authorize_ok(&["example.com"], "api.example.com"));
        assert!(authorize_ok(&["example.com"], "*.api.example.com"));
        assert!(authorize_ok(&["example.com"], "=api.example.com"));
        assert!(!authorize_ok(&["example.com"], "example.org"));
        assert!(!authorize_ok(&["example.com"], "badexample.com"));
        // Wildcard grant: subdomains only, never the apex — including
        // via a requested domain rule that would claim it.
        assert!(authorize_ok(&["*.example.com"], "api.example.com"));
        assert!(authorize_ok(&["*.example.com"], "*.example.com"));
        assert!(authorize_ok(&["*.example.com"], "*.api.example.com"));
        assert!(!authorize_ok(&["*.example.com"], "example.com"));
        assert!(!authorize_ok(&["*.example.com"], "=example.com"));
        // Exact-host grant: only that host, no domain widening.
        assert!(authorize_ok(&["=api.example.com"], "=api.example.com"));
        assert!(!authorize_ok(&["=api.example.com"], "api.example.com"));
        assert!(!authorize_ok(&["=api.example.com"], "*.api.example.com"));
        assert!(!authorize_ok(&["=api.example.com"], "=other.example.com"));
    }

    #[test]
    fn url_prefix_containment_respects_origin_path_and_query() {
        assert!(authorize_ok(
            &["https://app.example.com/api"],
            "https://app.example.com/api"
        ));
        assert!(authorize_ok(
            &["https://app.example.com/api"],
            "https://app.example.com/api/v1"
        ));
        // Segment boundary: /api does not contain /api-admin.
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "https://app.example.com/api-admin"
        ));
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "https://app.example.com/"
        ));
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "https://other.example.com/api"
        ));
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "http://app.example.com/api"
        ));
        // A URL grant never contains a host/domain rule: those claim
        // every path on the host.
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "app.example.com"
        ));
        assert!(!authorize_ok(
            &["https://app.example.com/api"],
            "=app.example.com"
        ));
        // Domain/host/CIDR grants do contain URL prefixes on their hosts.
        assert!(authorize_ok(
            &["example.com"],
            "https://api.example.com/anything"
        ));
        assert!(authorize_ok(
            &["=api.example.com"],
            "https://api.example.com/anything"
        ));
        assert!(!authorize_ok(
            &["*.example.com"],
            "https://example.com/anything"
        ));
        assert!(authorize_ok(&["203.0.113.0/24"], "https://203.0.113.7/api"));
        assert!(!authorize_ok(
            &["203.0.113.0/24"],
            "https://203.0.114.7/api"
        ));
    }

    #[test]
    fn undecidable_containment_fails_closed() {
        // A hostname under an IP/CIDR grant (or an IP under a domain
        // grant) could resolve anywhere; the operator must re-issue in
        // a decidable form rather than the request being waved through.
        assert!(!authorize_ok(&["203.0.113.0/24"], "example.com"));
        assert!(!authorize_ok(&["example.com"], "203.0.113.7"));
        assert!(!authorize_ok(&["example.com"], "203.0.113.0/24"));
        // Union coverage is not single-rule containment: two /25s do
        // not authorize their /24.
        assert!(!authorize_ok(
            &["10.0.0.0/25", "10.0.0.128/25"],
            "10.0.0.0/24"
        ));
    }

    #[test]
    fn a_request_naming_an_excluded_target_is_refused() {
        let mut grant = grant(&["example.com"]);
        grant.out_of_scope = vec!["billing.example.com".to_string()];
        let refusal = authorize(
            &grant,
            &["billing.example.com".to_string()],
            1,
            1,
            chrono::Utc::now(),
        )
        .expect_err("excluded target must be refused, not authorized-then-blocked");
        assert!(
            matches!(refusal, GrantRefusal::OutsideGrant { .. }),
            "{refusal:?}"
        );
    }

    #[test]
    fn token_matches_is_exact() {
        assert!(token_matches("eng_abc123", "eng_abc123"));
        assert!(!token_matches("eng_abc124", "eng_abc123"));
        assert!(!token_matches("eng_abc12", "eng_abc123"));
        assert!(!token_matches("eng_abc1234", "eng_abc123"));
        assert!(!token_matches("", "eng_abc123"));
        assert!(token_matches("", ""));
    }

    #[test]
    fn fresh_tokens_are_unique_and_prefixed() {
        let a = fresh_token();
        let b = fresh_token();
        assert!(a.starts_with("eng_"));
        assert_ne!(a, b);
    }
}
