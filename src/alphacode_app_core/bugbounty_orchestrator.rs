//! Evidence-led bug bounty task orchestration.
//!
//! A task graph bounds execution; it does not establish exhaustive coverage.
//! Keep discovery, partial execution, and proof verification distinct.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::alphacode_app_core::bugbounty_error::{BountyError, RetryClass, classify_retry};
use crate::alphacode_security_core::coverage::{self, CoverageDashboard, CoverageTracker};
use crate::alphacode_security_core::proof::{HttpExchange, ProofObject, ProofVerdict};
use crate::alphacode_security_core::{
    EvidenceType, Hypothesis, HypothesisEvidence, HypothesisSet, VulnerabilityClass,
    control_ledger::{CanaryGate, CanaryVerdict, ControlLedger, ControlOutcome, ControlRecord},
    effort_planner::{self, EffortPlan, EvidencedHypothesis},
    gap_audit::{AuditCell, CellState, Gap, GapAudit},
};

mod tool_effect;
pub use tool_effect::ToolEffect;

/// Default ceiling on hypothesis tasks in flight simultaneously.
///
/// Four is deliberately modest. Each in-flight task is a scanner process that
/// already runs its own worker pool, and the network gate serializes writes to
/// one host regardless. The window exists to stop the orchestration layer from
/// being the bottleneck, not to maximise parallel sockets at the target: the
/// engagement's declared rate limit, not this number, is what protects the
/// target. [`BugBountyOrchestrator::set_max_in_flight_hypotheses`] changes it.
pub const DEFAULT_MAX_IN_FLIGHT_HYPOTHESES: u32 = 4;

/// The current phase of the bug bounty workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BountyPhase {
    Reconnaissance,
    AttackSurfaceMapping,
    VulnerabilityDiscovery,
    Exploitation,
    Reporting,
    Complete,
}

impl BountyPhase {
    /// Get the next phase in the workflow.
    pub fn next(&self) -> Option<Self> {
        match self {
            Self::Reconnaissance => Some(Self::AttackSurfaceMapping),
            Self::AttackSurfaceMapping => Some(Self::VulnerabilityDiscovery),
            Self::VulnerabilityDiscovery => Some(Self::Exploitation),
            Self::Exploitation => Some(Self::Reporting),
            Self::Reporting => Some(Self::Complete),
            Self::Complete => None,
        }
    }

    /// Get a human-readable description of the phase.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Reconnaissance => {
                "Reconnaissance: subdomain enumeration, port scanning, service discovery"
            }
            Self::AttackSurfaceMapping => {
                "Attack Surface Mapping: URL collection, content discovery, parameter extraction"
            }
            Self::VulnerabilityDiscovery => {
                "Vulnerability Discovery: template scanning, fuzzing, manual testing"
            }
            Self::Exploitation => {
                "Exploitation: targeted attacks based on discovered vulnerabilities"
            }
            Self::Reporting => "Reporting: comprehensive vulnerability documentation",
            Self::Complete => "Complete: all phases finished",
        }
    }
}

/// A single task in the bug bounty workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BountyTask {
    /// Unique task identifier
    pub id: String,
    /// Human-readable task name
    pub name: String,
    /// Task description
    pub description: String,
    /// The tool to execute for this task
    pub tool: String,
    /// Tool parameters
    pub params: serde_json::Value,
    /// The phase this task belongs to
    pub phase: BountyPhase,
    /// Whether this task has been completed
    pub completed: bool,
    /// Task result (populated after execution)
    pub result: Option<String>,
    /// Dependencies — tasks that must complete before this one
    pub dependencies: Vec<String>,
    /// Priority (lower = higher priority)
    pub priority: u32,
    /// Estimated duration in seconds
    pub estimated_duration: u64,
    /// Retry count
    pub retry_count: u32,
    /// Maximum retries
    pub max_retries: u32,
}

impl BountyTask {
    /// What this task does to the target, from its tool and parameters.
    ///
    /// The old implementation answered "may this be replayed?" with a six-name
    /// allowlist, which silently made `max_retries` dead for every scanner and
    /// forced read-only sweeps to take the per-host writer lock. See
    /// [`tool_effect`] for the classification and why the two questions are
    /// separate.
    pub fn effect(&self) -> ToolEffect {
        tool_effect::escalate_for_params(
            tool_effect::classify(&self.tool, &self.params),
            &self.params,
        )
    }

    /// Only non-mutating tasks are safe to replay without reconciliation.
    pub fn replay_safe(&self) -> bool {
        self.effect().replay_safe()
    }

    /// Whether this task must hold the per-host writer lock while it runs.
    pub fn requires_host_exclusion(&self) -> bool {
        self.effect().requires_host_exclusion()
    }
}

/// Audit of one executor attempt. Input indices refer to the persisted manifest.
/// Completing a task makes its observations available to dependents; this audit
/// separately records whether every hydrated call and observation was retained.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskCoverage {
    pub target: String,
    pub task_id: String,
    /// The tool the task declared. Summaries attribute the attempt to
    /// this tool; the binary that actually ran (a fallback substitute)
    /// is `resolved_tool`. Before the split, a missing `amass` that fell
    /// back to `subfinder` was reported as a subfinder execution, so the
    /// run summary mislabelled which tools had actually been exercised.
    pub tool: String,
    /// The binary that actually executed, when tool resolution
    /// substituted a fallback for the declared tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_tool: Option<String>,
    pub inputs_planned: usize,
    pub inputs_attempted: usize,
    pub successful_calls: usize,
    pub in_flight_input_index: Option<usize>,
    pub failed_input_indices: Vec<usize>,
    pub deferred_input_indices: Vec<usize>,
    pub omitted_observation_lines: usize,
    pub aggregate_output_truncated: bool,
    pub stop_reason: String,
    pub input_manifest: String,
    pub raw_artifacts: Vec<String>,
    /// The controlled identity this attempt ran as, when the task declared
    /// one (`params.actor`). Feeds per-actor coverage (Doctrine A12):
    /// without it the dashboard can only record anonymous coverage, which
    /// never satisfies a cross-actor authorization cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The concrete endpoints each hydrated call touched, grouped by call
    /// index (one entry per call, matching `inputs_attempted` indexing).
    /// The coverage dashboard builds per-endpoint records from these;
    /// before this field existed it could only see the aggregate target
    /// and had to fabricate endpoint/method/class from task bookkeeping.
    #[serde(default)]
    pub input_endpoints: Vec<Vec<String>>,
    /// RFC 3339 instant the attempt finished, when it finished. Attempts
    /// recorded before this field existed deserialize with `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

impl TaskCoverage {
    pub fn is_partial(&self) -> bool {
        self.in_flight_input_index.is_some()
            || self.successful_calls < self.inputs_planned
            || !self.failed_input_indices.is_empty()
            || !self.deferred_input_indices.is_empty()
            || self.omitted_observation_lines > 0
            || self.aggregate_output_truncated
    }
}

/// Marker the executor appends to a task result whose coverage is
/// incomplete (failed or deferred inputs). The orchestrator keys on it to
/// keep such tasks *uncompleted*: their output is ingested, but they do
/// not satisfy dependents and are re-run on resume, instead of a partial
/// fan-out silently counting as done.
pub const PARTIAL_COVERAGE_MARKER: &str = "[coverage] PARTIAL";

/// Map a task id to the vulnerability class it tests, when it tests one.
///
/// Task ids are bookkeeping (`scan_sqli_all`, `followup_xss_deep_…`), not
/// classes; the coverage dashboard used to report them *as* classes, so
/// its untested-class list was task names and real classes never
/// appeared. Returns `None` for tasks that test no single class (recon,
/// surface mapping, reporting): their attempts still record, under their
/// task id, but they do not enter the planned class universe.
///
/// When an id names two classes, the one it mentions *first* wins: ids
/// are generated origin-first (`followup_authz_…_idor_…` is the authz
/// retest of an IDOR-shaped endpoint), so the earliest keyword is the
/// class the task was created to test and later ones name the target's
/// shape. List order breaks position ties.
fn vuln_class_for_task(task_id: &str) -> Option<String> {
    let id = task_id.to_lowercase();
    // Class-matrix tasks embed the canonical slug directly
    // (`matrix_<slug>_<asset-suffix>`), so match the longest shipped slug the id
    // starts with after the prefix. This is what keeps class accounting whole as
    // the checklist grows: a class the keyword table below has no alias for
    // still maps, so its tasks are marked tried and the coverage gate can close
    // instead of pinning on a cell that can never be resolved. Longest-match
    // wins so `idor-write` is not read as `idor`.
    if let Some(rest) = id.strip_prefix("matrix_") {
        let mut best: Option<&'static str> = None;
        for class in crate::alphacode_security_core::coverage_checklist::checklist_classes() {
            if rest.starts_with(&class.slug)
                && best.is_none_or(|current| class.slug.len() > current.len())
            {
                best = Some(class.slug.as_str());
            }
        }
        if let Some(slug) = best {
            return Some(slug.to_string());
        }
    }
    const CLASS_KEYWORDS: &[(&str, &str)] = &[
        ("idor", "idor"),
        ("bola", "idor"),
        ("authz", "authorization"),
        ("matrix_auth", "authorization"),
        ("xss", "xss"),
        ("sqli", "sqli"),
        ("sqlmap", "sqli"),
        ("ssrf", "ssrf"),
        ("csrf", "csrf"),
        ("ssti", "ssti"),
        ("xxe", "xxe"),
        ("jwt", "jwt"),
        ("cors", "cors"),
        ("redirect", "open-redirect"),
        ("traversal", "path-traversal"),
        ("lfi", "path-traversal"),
        ("nosql", "nosql"),
        ("graphql", "graphql"),
        ("upload", "file-upload"),
        ("desync", "request-smuggling"),
        ("cache", "cache-poisoning"),
        ("prototype", "prototype-pollution"),
        ("race", "race-condition"),
        ("oauth", "oauth"),
        ("otp", "otp"),
        ("mfa", "mfa"),
        ("saml", "saml-sso"),
        ("sso", "saml-sso"),
        ("passkey", "passkeys"),
        ("webauthn", "passkeys"),
        ("business", "business-logic"),
        ("deserial", "deserialization"),
        ("crlf", "crlf"),
        ("takeover", "subdomain-takeover"),
        ("apikey", "apikey-leak"),
        ("api_key", "apikey-leak"),
        ("header", "security-headers"),
    ];
    CLASS_KEYWORDS
        .iter()
        .enumerate()
        .filter_map(|(order, (needle, class))| id.find(needle).map(|pos| (pos, order, *class)))
        .min_by_key(|(pos, order, _)| (*pos, *order))
        .map(|(_, _, class)| class.to_string())
}

/// Map a canonical class slug (the strings [`vuln_class_for_task`] and
/// the gap audit use) to the lifecycle type's vulnerability class.
/// Slugs with no honest counterpart return `None` and are simply not
/// mirrored into the hypothesis lifecycle, rather than being filed
/// under a class they are not.
fn vulnerability_class_for_slug(slug: &str) -> Option<VulnerabilityClass> {
    Some(match slug {
        "idor" => VulnerabilityClass::IdorBola,
        "authorization" => VulnerabilityClass::MissingAuthorization,
        "xss" => VulnerabilityClass::Xss,
        "sqli" => VulnerabilityClass::SqlInjection,
        "ssrf" => VulnerabilityClass::Ssrf,
        "csrf" => VulnerabilityClass::Csrf,
        "ssti" => VulnerabilityClass::Ssti,
        "xxe" => VulnerabilityClass::Xxe,
        "jwt" => VulnerabilityClass::JwtAttack,
        "cors" => VulnerabilityClass::CorsMisconfiguration,
        "open-redirect" => VulnerabilityClass::OpenRedirect,
        "path-traversal" => VulnerabilityClass::PathTraversal,
        "nosql" => VulnerabilityClass::NoSqlInjection,
        "graphql" => VulnerabilityClass::GraphQlInjection,
        "file-upload" => VulnerabilityClass::FileUpload,
        "request-smuggling" => VulnerabilityClass::HttpRequestSmuggling,
        "cache-poisoning" => VulnerabilityClass::CachePoisoning,
        "prototype-pollution" => VulnerabilityClass::PrototypePollution,
        "race-condition" => VulnerabilityClass::RaceCondition,
        "oauth" => VulnerabilityClass::OAuthMisconfiguration,
        "otp" | "mfa" => VulnerabilityClass::MfaBypass,
        "saml-sso" => VulnerabilityClass::SamlInjection,
        "passkeys" => VulnerabilityClass::AuthenticationBypass,
        "business-logic" => VulnerabilityClass::BusinessLogicFlaw,
        "deserialization" => VulnerabilityClass::InsecureDeserialization,
        "crlf" => VulnerabilityClass::HttpResponseSplitting,
        "subdomain-takeover" => VulnerabilityClass::SubdomainTakeover,
        "apikey-leak" => VulnerabilityClass::HardcodedCredentials,
        "security-headers" => VulnerabilityClass::Misconfiguration,
        _ => return None,
    })
}

/// A plausible DNS hostname: labels of alphanumerics/hyphens/underscores,
/// separated by dots, with no whitespace and no scheme or path.
fn is_hostname(candidate: &str) -> bool {
    if candidate.is_empty() || candidate.len() > 253 || candidate.starts_with('.') {
        return false;
    }
    let candidate = candidate.strip_suffix('.').unwrap_or(candidate);
    if !candidate.contains('.') {
        return false;
    }
    candidate.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// Split `host:port`, tolerating bracketed IPv6 and an `http://` prefix.
/// Returns the **host** (without the port) and the port, or `None` when there
/// is no port to extract.
fn split_host_port(candidate: &str) -> Option<(String, u16)> {
    let trimmed = candidate.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    // Drop any path/query/fragment before looking for the port.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);

    let (host, port_text): (&str, &str) = if let Some(close) = authority.strip_prefix('[') {
        // Bracketed IPv6 literal: [::1]:8080. The brackets stay on the host so
        // `format!("{host}:{port}")` is still a valid authority.
        let host_end = close.find(']')? + 2; // +1 for ']' consumed, +1 to include it
        let host = authority.get(..host_end)?;
        let after = authority.get(host_end..)?;
        (host, after.strip_prefix(':')?)
    } else {
        authority.rsplit_once(':')?
    };

    let port: u16 = port_text.trim().parse().ok()?;
    (port > 0).then(|| (host.to_string(), port))
}

/// The shape of the operator-supplied target, decided once at construction.
///
/// Until this existed the raw target string was fed verbatim to every tool:
/// a URL target (`http://127.0.0.1:3000`) was handed to the subdomain
/// enumerators as their `domain` argument, they rejected it, and every
/// downstream task starved behind the failed dependencies. Classification
/// is explicit now: the plan, the hydration and the report all read the
/// profile instead of re-guessing the shape from the string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetShape {
    /// A bare DNS name (`example.com`): subdomain enumeration applies.
    Domain,
    /// A single host/URL (`http://127.0.0.1:3000`, `example.com:8443`,
    /// `localhost:3000`): one web service is the whole surface.
    Url,
}

/// Everything the workflow needs to know about the target's shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetProfile {
    /// The target exactly as supplied.
    pub raw: String,
    pub shape: TargetShape,
    /// The URL surface tools seed from (`https://example.com` for a domain
    /// target, the URL itself for a URL target).
    pub root_url: String,
    /// The bare host (no scheme, port, path or userinfo): `127.0.0.1`,
    /// `app.example.com`. This is what DNS-shaped tools may receive.
    pub dns_host: String,
    /// The DNS name subdomain/archive tools may enumerate, when the host
    /// is a dotted DNS name. `None` for IP literals, `localhost` and
    /// single-label hosts — there is nothing to enumerate.
    pub recon_domain: Option<String>,
    /// Whether subdomain enumeration and archive mining can yield
    /// anything at all for this target.
    pub domain_recon_applicable: bool,
}

impl TargetProfile {
    /// One-line operator-facing description, printed at run start.
    pub fn describe(&self) -> String {
        match self.shape {
            TargetShape::Domain => format!(
                "domain target {}; subdomain enumeration and archive mining apply",
                self.raw
            ),
            TargetShape::Url if self.domain_recon_applicable => format!(
                "URL target {}; host {} also gets domain recon",
                self.raw,
                self.recon_domain.as_deref().unwrap_or_default()
            ),
            TargetShape::Url => format!(
                "single-host URL target {}; no subdomain enumeration or archive mining applies",
                self.raw
            ),
        }
    }
}

/// Classify the operator-supplied target string.
///
/// A scheme, a port, an IP literal or a single-label host all make the
/// target a single host; only a bare dotted DNS name is a domain target.
/// The classification never rewrites the target for scope purposes — the
/// scope policy still sees the raw string — it only decides which plan
/// steps and tool arguments make sense.
pub fn classify_target(target: &str) -> TargetProfile {
    let raw = target.trim().to_string();
    let lower = raw.to_ascii_lowercase();
    let has_scheme = lower.starts_with("http://") || lower.starts_with("https://");

    // Authority: scheme and path/query/fragment removed, userinfo removed.
    let after_scheme = if has_scheme {
        raw.split_once("://").map(|(_, rest)| rest).unwrap_or(&raw)
    } else {
        raw.as_str()
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let authority = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);

    // Host without port (split_host_port keeps brackets on IPv6 hosts).
    let (dns_host, has_port) = match split_host_port(authority) {
        Some((host, _port)) => (host, true),
        None => (authority.to_string(), false),
    };
    let dns_host = dns_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();

    let is_ip = dns_host.parse::<std::net::IpAddr>().is_ok();
    let is_localhost = dns_host.eq_ignore_ascii_case("localhost");
    let recon_domain = if !is_ip && !is_localhost && is_hostname(&dns_host) {
        Some(dns_host.clone())
    } else {
        None
    };
    let domain_recon_applicable = recon_domain.is_some();

    if !has_scheme && !has_port && !is_ip && recon_domain.is_some() {
        return TargetProfile {
            root_url: format!("https://{raw}"),
            shape: TargetShape::Domain,
            dns_host,
            recon_domain,
            domain_recon_applicable,
            raw,
        };
    }

    // Single-host target. The scheme for a bare authority follows the
    // host: loopback, IP literals and single-label hosts are plain HTTP
    // in practice; a public DNS name with an explicit port keeps HTTPS.
    let root_url = if has_scheme {
        raw.clone()
    } else if is_ip || is_localhost || recon_domain.is_none() {
        format!("http://{raw}")
    } else {
        format!("https://{raw}")
    };
    TargetProfile {
        raw,
        shape: TargetShape::Url,
        root_url,
        dns_host,
        recon_domain,
        domain_recon_applicable,
    }
}

/// A plan step the target's shape makes meaningless, recorded at plan
/// time with its reason instead of being inserted to fail at runtime.
///
/// The v1.1.36 Juice Shop run inserted subdomain enumeration for a
/// loopback URL target; the steps failed, the report counted the
/// failures, and their dependents starved. A skipped step is stated up
/// front and never counted as attempted work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPlanStep {
    pub task_id: String,
    pub tool: String,
    pub reason: String,
}

/// The plan steps skipped for a target profile, with reasons. Shared by
/// `initialize` (which omits them from the graph) and the CLI (which
/// prints them before the run), so the two can never disagree.
pub fn plan_skips(profile: &TargetProfile) -> Vec<SkippedPlanStep> {
    if profile.domain_recon_applicable {
        return Vec::new();
    }
    let reason = format!(
        "target {} is a single host ({}); there is no domain to enumerate",
        profile.raw, profile.dns_host
    );
    let archive_reason = format!(
        "archive mining needs a public domain; target {} is a single host ({})",
        profile.raw, profile.dns_host
    );
    vec![
        SkippedPlanStep {
            task_id: "recon_subfinder".into(),
            tool: "subfinder".into(),
            reason: reason.clone(),
        },
        SkippedPlanStep {
            task_id: "recon_amass".into(),
            tool: "amass".into(),
            reason: reason.clone(),
        },
        SkippedPlanStep {
            task_id: "recon_assetfinder".into(),
            tool: "assetfinder".into(),
            reason: reason.clone(),
        },
        SkippedPlanStep {
            task_id: "surface_dns_watch".into(),
            tool: "dnsx".into(),
            reason: "no discovered subdomains to watch; the seed host is probed directly".into(),
        },
        SkippedPlanStep {
            task_id: "surface_gau".into(),
            tool: "gau".into(),
            reason: archive_reason.clone(),
        },
        SkippedPlanStep {
            task_id: "surface_waybackurls".into(),
            tool: "waybackurls".into(),
            reason: archive_reason,
        },
    ]
}

/// Recover a port number from a scanner line.
///
/// Accepts a bare `443`, a `host:443` pair, and the trailing `443/tcp` form
/// that nmap prints. Returns `None` for anything else so a line of banner
/// text is not silently turned into port 0.
fn parse_port(line: &str) -> Option<u16> {
    let first = line.trim();
    if let Some((_, port)) = first.rsplit_once(':') {
        let port = port.split('/').next().unwrap_or(port);
        return port.parse().ok().filter(|p: &u16| *p > 0);
    }
    // nmap: "443/tcp open https"
    let leading = first.split_whitespace().next().unwrap_or_default();
    let digits = leading.split('/').next().unwrap_or_default();
    digits.parse().ok().filter(|p: &u16| *p > 0)
}

/// Heuristic: does this line look like a scanner-reported vulnerability?
///
/// Requires a severity-ish or template-ish marker so that ordinary output
/// (headers, URLs, banners) is not recorded as a finding.
fn is_vulnerability_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();

    // Severity tags come from `nuclei`/`nikto` as a bracketed token. Matching
    // them with a plain `contains` was wrong in both directions: it fired on the
    // bare word "info" ("information") and the tag "low" matched ordinary words
    // like "allow", "follow" and "below", so recon chatter became scanner leads.
    const SEVERITY_TAGS: &[&str] = &["[critical]", "[high]", "[medium]", "[low]", "[info]"];
    if SEVERITY_TAGS.iter().any(|tag| lower.contains(tag)) {
        return true;
    }

    // Free-text markers are matched only as whole words for the same reason:
    // `contains("exploit")` also matches "exploitation" (fine) but
    // `contains("vulnerable")` used to match inside unrelated identifiers.
    const WORD_MARKERS: &[&str] = &[
        "vulnerability",
        "vulnerable",
        "injection",
        "misconfiguration",
        "disclosure",
        "exploit",
    ];
    if WORD_MARKERS.iter().any(|marker| has_word(&lower, marker)) {
        return true;
    }

    // These are unambiguous as prefixes.
    lower.contains("found:") || lower.contains("reflected")
}

/// Whether `haystack` contains `needle` delimited by non-alphanumeric bytes.
///
/// Both inputs are expected to be lowercase ASCII. Hyphens and underscores count
/// as delimiters, so `sql-injection` and `injection_found` still match.
fn has_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    for (begin, _) in haystack.match_indices(needle) {
        let end = begin + needle.len();
        let left_ok = begin == 0 || !bytes[begin - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

/// Consecutive completed turns that produce no new signal before the hunt is
/// considered to have stopped yielding results.
///
/// Dry turns affect the stop reason only after runnable work is exhausted;
/// they never cancel pending runnable coverage.
const NO_SIGNAL_TURN_LIMIT: u32 = 10;

/// Upper bound on how many (asset × class) tasks `plan_class_matrix_tasks`
/// adds per call.
///
/// The class universe is ~102 classes (the full OWASP WSTG-width checklist) and
/// a hunt can discover hundreds of assets, so the full cross product is
/// unbounded. This caps one call; repeated calls keep extending coverage wave by
/// wave, which is the intent — grow coverage deliberately rather than exploding
/// the graph once. It is set above the class count so a single call always
/// covers every class on the first asset it considers: at 64, two classes
/// rotated through a multi-asset inventory before the rest of the checklist had
/// been planned at all, which made breadth-first coverage take many more waves
/// than the sweep needs.
const MAX_CLASS_MATRIX_TASKS: usize = 160;

/// Upper bound on how many assets `plan_class_matrix_tasks` considers per call.
/// Deterministic (sorted) so repeated calls make predictable progress through
/// the asset inventory instead of re-planning the same first assets.
const MAX_CLASS_MATRIX_ASSETS_PER_CALL: usize = 8;

/// Ceiling on the total agent-directed work list.
///
/// Per-call caps bound one call, not the graph: a hunt that discovers
/// thousands of URLs would otherwise keep adding (asset × class) jobs for the
/// life of the run, growing `tasks` without bound and making every
/// `tasks.read()`-guarded operation slower. The work list is a checklist for
/// the current sweep, not an inventory of every pair that could ever exist;
/// once it is full, coverage closes by testing what is listed and re-planning
/// from the classes that remain.
///
/// Sized to hold a breadth-first sweep of the full class universe across a real
/// program's asset inventory — 102 classes is a single scan of ~5 assets, or a
/// scan of the primary asset with room for the per-class technique/bypass
/// follow-ups a hunt generates as it confirms boundaries. Too small a ceiling
/// silently drops the tail of the inventory (assets sorted after the cap are
/// never planned), which reads as "swept" when it was truncated.
const MAX_AGENT_WORKLIST_TASKS: usize = 2048;

/// The tool name that marks a task as *agent-directed* work.
///
/// The orchestrator's dispatch path is headless: every task it runs is a
/// scanner binary in [`crate::alphacode_app_core::tool::bounty_bridge::SUPPORTED_TASK_TOOLS`],
/// hydrated by `bugbounty_executor::build_tool_inputs` and spawned through
/// `run_task_tool`. A "test vulnerability class X on asset Y" job has no such
/// binary — it is a hunting instruction for the reasoning agent, which owns
/// httpflow/http/browser sessions, controls and proof.
///
/// Emitting those jobs as ordinary graph tasks was a defect with two
/// measured effects: each one failed permanently with "tool not found and no
/// fallback", and because a failed task is never completed, `stop_decision`
/// could never report `SurfaceExhausted` — the run ended claiming outstanding
/// work forever without testing a single class. They are now a distinct kind:
/// excluded from probe selection (`get_ready_tasks`,
/// `get_tasks_for_phase`), excluded from phase pending counts (which is what
/// the phase loop drains), and published to the agent as a ranked checklist by
/// [`BugBountyOrchestrator::agent_worklist`].
pub const AGENT_DIRECTED_TASK_TOOL: &str = "agent_hunt";

/// Whether `tool` marks an agent-directed (non-probe) task.
pub fn is_agent_directed_task_tool(tool: &str) -> bool {
    tool == AGENT_DIRECTED_TASK_TOOL
}

/// A stable, filesystem- and id-safe suffix for an asset locator.
///
/// Task ids are `matrix_<class>_<suffix>`, so the suffix must be deterministic
/// (a second call must produce the same id for the same asset, or tasks would
/// duplicate) and must not carry characters that break the id. Non-alphanumeric
/// characters collapse to `_`, and a short FNV-1a hash of the *original* locator
/// is appended so two locators that collapse to the same readable prefix
/// (`https://a/b` and `https://a.b` both → `https_a_b`) still get distinct ids.
fn asset_task_suffix(locator: &str) -> String {
    let mut readable: String = locator
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    readable.truncate(48);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in locator.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{readable}_{hash:016x}")
}

const PERMANENT_RETRY_MARKERS: &[&str] = &[
    "no inputs hydrated",
    "prerequisite phase first",
    "indeterminate outcome",
    "could not start",
    "failed to run",
    "not found",
    "not installed",
    "permission denied",
    "unknown task",
    "scope",
];

const TRANSIENT_RETRY_MARKERS: &[&str] = &[
    "timed out",
    "timeout",
    "connection reset",
    "connection refused",
    "temporarily unavailable",
    "resource temporarily unavailable",
    "too many open files",
    "would block",
    "broken pipe",
    "unexpected eof",
    // A bare `"dns"` marker was wrong: it classified a permanent
    // misconfiguration ("dns name does not exist", "invalid dns record")
    // as transient. Only the resolver's retryable conditions belong here.
    "temporary failure in name resolution",
    "could not resolve host",
    "dns lookup failed",
];

/// Whether a failed task's error is one a second attempt can plausibly clear.
///
/// Legacy fallback for errors that were already stringified before they
/// reached the orchestrator (tool output, anyhow messages with no typed
/// payload). Typed errors never reach this function: [`note_failed_attempts`]
/// classifies those with [`RetryClass`] first (see `classify_retry`), and
/// only falls back here when the error carries no retry signal at all.
///
/// Retrying is not free: another attempt spends budget and sends more traffic
/// at the target. This therefore retries only *transient* conditions and
/// deliberately excludes the ones that are permanent by construction.
fn retry_is_safe(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    // Permanent by construction: retrying replays the same mistake.
    if PERMANENT_RETRY_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return false;
    }
    // Transient: the tool started but the environment, network or a peer was
    // momentarily unavailable.
    TRANSIENT_RETRY_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Hard ceiling on retries for any scanner task, whatever a task
/// template or a resumed checkpoint declares. A full scanner task
/// re-runs minutes of work per attempt; an unbounded declared
/// `max_retries` turned one failing task into an open-ended wave
/// loop. Total attempts per task are therefore at most
/// `1 + MAX_TASK_RETRIES`, and error classes below tighten further.
const MAX_TASK_RETRIES: u32 = 3;
/// Rate-limit failures get one backed-off retry: re-firing a full
/// scanner at a limiter that just refused it amplifies the refusal,
/// and a second refusal is the target's answer, not a transient.
const RATE_LIMIT_MAX_RETRIES: u32 = 1;
/// A timed-out scanner already spent its whole timeout budget
/// (recon tasks declare 300s); one retry, not three, bounds the
/// worst case per task instead of multiplying it.
const TIMEOUT_MAX_RETRIES: u32 = 1;

/// Why a scanner task may be retried, and therefore how often and
/// after how long. Distinct from [`RetryClass`], which only answers
/// whether a retry can help at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScannerRetryClass {
    RateLimited,
    Timeout,
    Transient,
}

impl ScannerRetryClass {
    /// Effective retry budget: the task's declared `max_retries`,
    /// bounded by the global ceiling and this class's tighter cap.
    fn retry_budget(self, declared_max_retries: u32) -> u32 {
        let class_cap = match self {
            Self::RateLimited => RATE_LIMIT_MAX_RETRIES,
            Self::Timeout => TIMEOUT_MAX_RETRIES,
            Self::Transient => MAX_TASK_RETRIES,
        };
        declared_max_retries.min(MAX_TASK_RETRIES).min(class_cap)
    }

    /// (base, cap) backoff in units; see [`retry_backoff`].
    fn backoff_units(self) -> (u64, u64) {
        match self {
            // Long enough for a limiter window to move.
            Self::RateLimited => (15, 60),
            Self::Timeout => (5, 30),
            Self::Transient => (2, 30),
        }
    }
}

/// One backoff unit. Seconds in production; milliseconds under
/// test so retry-loop tests exercise the cooldown path without
/// sleeping real backoff (ratios and caps are identical).
fn retry_backoff_unit() -> std::time::Duration {
    if cfg!(test) {
        std::time::Duration::from_millis(1)
    } else {
        std::time::Duration::from_secs(1)
    }
}

/// Exponential backoff with deterministic per-task jitter for the
/// `retry_number`-th retry (1-based): base doubling per attempt,
/// +0–25% jitter hashed from the task id so a 6-wide wave that
/// failed together does not re-fire together, capped per class.
/// The total wait across a task's whole retry budget is bounded by
/// `MAX_TASK_RETRIES` capped delays.
fn retry_backoff(
    class: ScannerRetryClass,
    retry_number: u32,
    task_id: &str,
) -> std::time::Duration {
    let (base, cap) = class.backoff_units();
    let exponent = retry_number.saturating_sub(1).min(4);
    let exponential = base.saturating_mul(1u64 << exponent);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in task_id.bytes().chain(retry_number.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let jitter_permille = hash % 251;
    let jittered = exponential + exponential * jitter_permille / 1000;
    retry_backoff_unit() * u32::try_from(jittered.min(cap)).unwrap_or(u32::MAX)
}

const RATE_LIMIT_MARKERS: &[&str] = &[
    "429",
    "rate limit",
    "rate-limit",
    "ratelimit",
    "too many requests",
    "retry-after",
    "retry after",
];

/// Classify a failed scanner attempt for retry budget/backoff, or
/// `None` when no retry may run. Typed classification decides
/// first ([`classify_retry`]): a typed permanent error never
/// retries whatever its message contains, and string markers only
/// *tighten* a typed-transient error into the rate-limit/timeout
/// budget. Only an untyped error falls back to markers, with
/// permanent markers winning over rate-limit ones.
fn scanner_retry_class(err: &anyhow::Error) -> Option<ScannerRetryClass> {
    let lower = err.to_string().to_ascii_lowercase();
    let rate_limited = RATE_LIMIT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker));
    let timed_out = lower.contains("timed out") || lower.contains("timeout");
    match classify_retry(err) {
        RetryClass::Permanent => None,
        RetryClass::Transient => {
            // Typed rate-limit/timeout anywhere in the cause chain
            // (a wrapped `ResourceExhausted`/`ToolTimeout` keeps its
            // class even when the wrapper message is generic).
            let mut typed = None;
            for cause in err.chain() {
                if let Some(bounty) = cause.downcast_ref::<BountyError>() {
                    match bounty {
                        BountyError::ResourceExhausted { .. } => {
                            typed = Some(ScannerRetryClass::RateLimited);
                            break;
                        }
                        BountyError::ToolTimeout { .. } => {
                            typed = Some(ScannerRetryClass::Timeout);
                        }
                        _ => {}
                    }
                } else if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
                    && io_err.kind() == std::io::ErrorKind::TimedOut
                {
                    typed = Some(ScannerRetryClass::Timeout);
                } else if cause
                    .downcast_ref::<tokio::time::error::Elapsed>()
                    .is_some()
                {
                    typed = Some(ScannerRetryClass::Timeout);
                }
            }
            Some(typed.unwrap_or(if rate_limited {
                ScannerRetryClass::RateLimited
            } else if timed_out {
                ScannerRetryClass::Timeout
            } else {
                ScannerRetryClass::Transient
            }))
        }
        RetryClass::Unknown => {
            if PERMANENT_RETRY_MARKERS
                .iter()
                .any(|marker| lower.contains(marker))
            {
                None
            } else if rate_limited {
                Some(ScannerRetryClass::RateLimited)
            } else if retry_is_safe(&lower) {
                Some(if timed_out {
                    ScannerRetryClass::Timeout
                } else {
                    ScannerRetryClass::Transient
                })
            } else {
                None
            }
        }
    }
}

/// Collapse per-attempt results to one entry per task, keeping only the
/// last attempt for each id.
///
/// A task that fails transiently, is retried and then succeeds produces
/// two entries in wave order — the first `Err` and the final `Ok`.
/// Counting both makes a phase that ultimately succeeded report a
/// failure, so callers that tally outcomes (notably
/// `run_parallel_workflow`) must see only the final result per task.
/// The position of the first entry is kept; only its value is replaced.
fn final_results_by_task(results: Vec<(String, Result<String>)>) -> Vec<(String, Result<String>)> {
    let mut final_results: Vec<(String, Result<String>)> = Vec::new();
    for (id, result) in results {
        if let Some(existing) = final_results
            .iter_mut()
            .find(|(existing_id, _)| *existing_id == id)
        {
            existing.1 = result;
        } else {
            final_results.push((id, result));
        }
    }
    final_results
}

/// Why the orchestrator stopped working.
///
/// The whole point of this enum is that "it stopped" is never an acceptable
/// answer on its own. Every exit path names a cause, so a short run can be
/// distinguished from a *finished* one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Every task has run and there is nothing left to execute.
    SurfaceExhausted,
    /// The generated queue ended, but a recorded attempt still has gaps.
    CoverageIncomplete,
    /// Tasks remain, but all of them are waiting on prerequisites that can
    /// never complete (a failed dependency).
    Blocked,
    /// The last stretch of work produced no new signal, so continuing would
    /// just burn budget re-confirming what is already known.
    NoNewSignal,
    /// Still working.
    Continue,
}

impl StopReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SurfaceExhausted => "surface_exhausted",
            Self::CoverageIncomplete => "coverage_incomplete",
            Self::Blocked => "blocked",
            Self::NoNewSignal => "no_new_signal",
            Self::Continue => "continue",
        }
    }

    /// Whether this reason means the hunt is over.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Continue)
    }
}

/// An evidence-verified finding: a claim that survived the proof gate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedFinding {
    pub id: String,
    pub proof: ProofObject,
    /// What the proof established, for the report.
    pub observations: Vec<String>,
}

/// The bug bounty orchestrator — manages the complete workflow.
#[derive(Debug, Clone)]
pub struct BugBountyOrchestrator {
    /// Shared asset, evidence and hypothesis state, retained across resume.
    pub intelligence:
        Arc<RwLock<crate::alphacode_security_core::investigation::InvestigationIntelligence>>,
    /// The target domain or URL
    pub target: String,
    /// The target's classified shape, computed once at construction.
    pub target_profile: TargetProfile,
    /// Plan steps omitted at `initialize` time because the target's
    /// shape makes them meaningless, each with its reason.
    pub skipped_plan_steps: Arc<RwLock<Vec<SkippedPlanStep>>>,
    /// Tasks whose failure is final for this run (permanent error, or
    /// retries exhausted), with the failure reason. A terminally failed
    /// dependency no longer starves its dependents: they run with
    /// whatever inputs hydration can build (the seed target at minimum)
    /// and fail honestly if even that is impossible.
    pub terminal_task_failures: Arc<RwLock<HashMap<String, String>>>,
    /// Durable experiment outcomes prevent replaying a dead end on unchanged evidence.
    pub hypothesis_trials: Arc<
        RwLock<
            std::collections::BTreeMap<
                String,
                crate::alphacode_security_core::hunt_strategy::HypothesisTrial,
            >,
        >,
    >,
    pub program_rules: Arc<RwLock<crate::alphacode_security_core::hunt_strategy::ProgramRules>>,
    /// Current phase
    pub current_phase: Arc<RwLock<BountyPhase>>,
    /// All tasks in the workflow
    pub tasks: Arc<RwLock<HashMap<String, BountyTask>>>,
    /// Discovered subdomains
    pub subdomains: Arc<RwLock<HashSet<String>>>,
    /// Discovered URLs
    pub urls: Arc<RwLock<HashSet<String>>>,
    /// Unverified candidates harvested from scanner output.
    ///
    /// These are keyword matches on tool stdout. They are *not* findings: no
    /// request was necessarily sent and no response was necessarily seen. A
    /// candidate becomes a finding only by passing through
    /// [`BugBountyOrchestrator::record_verified_finding`].
    pub vulnerabilities: Arc<RwLock<HashMap<String, String>>>,
    /// Persistent hypothesis lifecycle, mirrored from the effort
    /// planner's per-wave hypotheses: inserted when a gap is planned,
    /// fed evidence as task outcomes land, marked insufficient when a
    /// measurement proves invalid, and consulted for promotion before
    /// follow-up tasks are generated. The planner's own hypotheses stay
    /// ephemeral; this set is the memory across waves.
    pub hypothesis_set: Arc<RwLock<HypothesisSet>>,
    /// Findings whose structured proof verified against observed exchanges.
    pub verified_findings: Arc<RwLock<HashMap<String, VerifiedFinding>>>,
    /// HTTP exchanges actually observed, used to cross-check proofs.
    pub observed_exchanges: Arc<RwLock<Vec<HttpExchange>>>,
    /// Discovered ports
    pub ports: Arc<RwLock<HashSet<u16>>>,
    /// Discovered services
    pub services: Arc<RwLock<HashMap<String, String>>>,
    /// Each attempt is retained, including failed and interrupted fan-out.
    pub execution_coverage: Arc<RwLock<Vec<TaskCoverage>>>,
    /// Cache for tool resolution results to avoid repeated `which` calls.
    pub tool_resolution_cache: Arc<RwLock<HashMap<String, String>>>,
    /// Verdicts on security controls that were exercised.
    ///
    /// A control proven to work is recorded here and stops consuming budget.
    /// This is what prevents re-characterising a rate limiter that already
    /// throttled correctly: once `ControlWorks`, the planner is told to move on.
    pub control_ledger: Arc<RwLock<ControlLedger>>,
    /// The (surface × vulnerability-class) matrix.
    ///
    /// Its empty cells *are* the coverage-gap list. Building it during the
    /// engagement is what makes the wrap-up audit derive from data instead of
    /// recollection.
    pub gap_audit: Arc<RwLock<GapAudit>>,
    /// Per-tool outcome history, recorded as execution waves complete.
    /// This is the feedback signal the scheduler was missing: until now
    /// the learning engine's outcome stats existed but no live code fed
    /// them, so task order never changed in response to what a hunt
    /// actually found. `adapt_pending_priorities` consumes this map.
    pub tool_outcomes:
        Arc<RwLock<HashMap<String, crate::alphacode_security_core::ActionOutcomeStats>>>,
    /// The adaptive decision cycle: fed by `record_task_outcomes` with
    /// every wave's per-task outcome, so its action ranking, stopping
    /// judgement and trajectory reflect what the hunt actually did —
    /// not an empty history. The cycle is in-memory only and is NOT
    /// persisted on `--resume` (the same pre-existing gap as
    /// `tool_outcomes`): a resumed run rebuilds it from an empty
    /// history. `cycle_snapshot` exposes its state for reports.
    pub cycle: Arc<RwLock<crate::alphacode_security_core::AdaptiveCycle>>,
    /// The priority each task had when first observed, captured before
    /// any adaptation. Adaptations are always recomputed from this base
    /// so repeated waves cannot compound drift.
    base_priorities: Arc<RwLock<HashMap<String, u32>>>,
    task_pool: Arc<crate::alphacode_security_core::probe_runtime::ProbePool>,
    /// Ceiling on hypothesis tasks in flight simultaneously.
    ///
    /// See `adaptive_hunt`: the hypothesis loop used to be strictly serial, so
    /// the orchestration layer was the bottleneck rather than the target. This
    /// is the window size; it is an atomic so a live run can widen or narrow it
    /// without rebuilding the orchestrator.
    max_in_flight: Arc<std::sync::atomic::AtomicU32>,
    /// Live count plus high-water mark of in-flight hypothesis tasks.
    in_flight: Arc<adaptive_hunt::InFlightMeter>,
}

/// Lifecycle mirror rows for the hypothesis set: (class, surface, blocker)
/// for every planned gap, consumed by `HypothesisSet::mirror`.
type HypothesisMirrorRows = Vec<(String, String, Option<String>)>;

/// Classes whose latest measurement came back Invalid: (class, blocker).
type InvalidHypothesisRows = Vec<(String, Option<String>)>;

impl BugBountyOrchestrator {
    /// Create a new orchestrator for the given target.
    pub fn new(target: impl Into<String>) -> Self {
        let target: String = target.into();
        Self {
            target_profile: classify_target(&target),
            skipped_plan_steps: Arc::new(RwLock::new(Vec::new())),
            terminal_task_failures: Arc::new(RwLock::new(HashMap::new())),
            target: target.clone(),
            hypothesis_trials: Arc::new(RwLock::new(Default::default())),
            program_rules: Arc::new(RwLock::new(Default::default())),
            intelligence: Arc::new(RwLock::new(Default::default())),
            current_phase: Arc::new(RwLock::new(BountyPhase::Reconnaissance)),
            tasks: Arc::new(RwLock::new(HashMap::new())),
            subdomains: Arc::new(RwLock::new(HashSet::new())),
            urls: Arc::new(RwLock::new(HashSet::new())),
            vulnerabilities: Arc::new(RwLock::new(HashMap::new())),
            hypothesis_set: Arc::new(RwLock::new(HypothesisSet::new())),
            verified_findings: Arc::new(RwLock::new(HashMap::new())),
            observed_exchanges: Arc::new(RwLock::new(Vec::new())),
            ports: Arc::new(RwLock::new(HashSet::new())),
            services: Arc::new(RwLock::new(HashMap::new())),
            execution_coverage: Arc::new(RwLock::new(Vec::new())),
            tool_resolution_cache: Arc::new(RwLock::new(HashMap::new())),
            control_ledger: Arc::new(RwLock::new(ControlLedger::new())),
            gap_audit: Arc::new(RwLock::new(GapAudit::new())),
            tool_outcomes: Arc::new(RwLock::new(HashMap::new())),
            base_priorities: Arc::new(RwLock::new(HashMap::new())),
            task_pool: Arc::new(
                crate::alphacode_security_core::probe_runtime::ProbePool::default(),
            ),
            max_in_flight: Arc::new(std::sync::atomic::AtomicU32::new(
                DEFAULT_MAX_IN_FLIGHT_HYPOTHESES,
            )),
            in_flight: Arc::new(adaptive_hunt::InFlightMeter::default()),
            cycle: Arc::new(RwLock::new(
                crate::alphacode_security_core::AdaptiveCycle::new(target),
            )),
        }
    }

    /// Record the verdict on one exercised security control.
    ///
    /// Returns the stored record. Recording `ControlWorks` permanently closes
    /// that (surface, class) question for planning purposes; recording
    /// `ControlBypassed`/`Finding` makes it a candidate that still needs an
    /// impact gate. `Invalid` keeps the question open and is never read as a
    /// negative result.
    pub async fn classify_control(
        &self,
        surface: impl Into<String>,
        control_class: impl Into<String>,
        outcome: ControlOutcome,
        reason: impl Into<String>,
    ) -> ControlRecord {
        let surface = surface.into();
        let control_class = control_class.into();
        let mut ledger = self.control_ledger.write().await;
        let record = ledger
            .classify(surface.as_str(), control_class.as_str(), outcome, reason)
            .clone();

        // Keep the coverage matrix consistent with the verdict, so the two
        // views cannot disagree at report time.
        let mut audit = self.gap_audit.write().await;
        let state = match record.outcome {
            ControlOutcome::ControlWorks => CellState::TestedHolds,
            ControlOutcome::ControlBypassed | ControlOutcome::Finding => CellState::TestedFails,
            ControlOutcome::Invalid => CellState::Invalid,
            ControlOutcome::Observation => CellState::Inspected,
        };
        if let Some(cell) = audit.get_mut(&surface, &control_class) {
            // The transition rules `GapAudit::insert` enforces, applied
            // at this caller because `get_mut` hands out the raw cell:
            // an observed failure is sticky, and a non-test verdict
            // (invalid / observation) can never downgrade a cell that
            // was actually exercised, in either direction.
            let erases_failure =
                cell.state == CellState::TestedFails && state != CellState::TestedFails;
            let downgrades_coverage =
                cell.state.counts_as_coverage() && !state.counts_as_coverage();
            if !erases_failure && !downgrades_coverage {
                cell.state = state;
                cell.evidence = record.reason.clone();
            }
        } else {
            // Verdict for a class the audit did not pre-plan (custom/legacy
            // class name): create the cell so the gap report and resume path
            // stay consistent with the control ledger.
            let mut cell = crate::alphacode_security_core::gap_audit::AuditCell::new(
                &surface,
                &control_class,
                state,
                crate::alphacode_security_core::effort_planner::ImpactTier::Limited,
                crate::alphacode_security_core::effort_planner::StateDepth::Stateless,
                crate::alphacode_security_core::effort_planner::OracleStrength::StateReadback,
            );
            cell.evidence = record.reason.clone();
            audit.insert(cell);
        }
        record
    }

    /// Register a surface/class cell that must be covered, without yet testing it.
    ///
    /// Called when attack surface is mapped, so unexercised cells exist (and can
    /// be reported as gaps) from the start rather than being noticed at wrap-up.
    pub async fn plan_coverage_cell(&self, cell: AuditCell) {
        self.gap_audit.write().await.insert(cell);
    }

    /// Should further budget be spent on this (surface, class) question?
    ///
    /// `false` once the control is proven to work or the fact has been recorded.
    pub async fn should_probe(&self, surface: &str, control_class: &str) -> bool {
        self.control_ledger
            .read()
            .await
            .should_continue(surface, control_class)
    }

    /// Rank hypotheses by expected value, so deep high-impact work is scheduled
    /// before cheap stateless work that teaches nothing.
    pub fn plan_effort(&self, hypotheses: Vec<EvidencedHypothesis>) -> EffortPlan {
        effort_planner::plan(hypotheses)
    }

    /// Rank the live gap audit with the effort planner and pull pending
    /// tasks that test the highest-value classes earlier in their phase.
    ///
    /// `plan_effort` existed since the planner was written but had no
    /// production caller: the task graph ran on hand-set priorities and
    /// the hypothesis layer never influenced scheduling. The gap audit is
    /// the orchestrator's hypothesis source — every unclosed cell becomes
    /// an evidenced hypothesis carrying its impact, depth and oracle (one
    /// per class, keeping the strongest surface) — so the plan is
    /// recomputed from live state. Boosts are applied relative to
    /// `base_priorities`, exactly like `adapt_pending_priorities`, so the
    /// two adjustments cannot compound across waves; this pass only ever
    /// pulls a task earlier, never pushes one later.
    pub async fn replan_from_gaps(&self) -> EffortPlan {
        let (hypotheses, mirror, invalid): (
            Vec<EvidencedHypothesis>,
            HypothesisMirrorRows,
            InvalidHypothesisRows,
        ) = {
            let audit = self.gap_audit.read().await;
            // Borrowed cells: this used to clone the whole matrix
            // (surfaces × 127 cells) twice per replan — once here,
            // once for the invalid rows below.
            let mut best_by_class: HashMap<&str, &AuditCell> = HashMap::new();
            for cell in audit.cells().filter(|cell| cell.state.is_gap()) {
                let score = cell.impact.base() * cell.oracle.factor().max(0.0);
                let dominated = best_by_class
                    .get(cell.class.as_str())
                    .is_some_and(|existing| {
                        existing.impact.base() * existing.oracle.factor().max(0.0) >= score
                    });
                if !dominated {
                    best_by_class.insert(cell.class.as_str(), cell);
                }
            }
            // Lifecycle mirror data: (class, surface, blocker) for every
            // planned gap, plus the classes whose measurement came back
            // Invalid in this audit.
            let mirror: HypothesisMirrorRows = best_by_class
                .values()
                .map(|cell| {
                    (
                        cell.class.clone(),
                        cell.surface.clone(),
                        cell.blocker.clone(),
                    )
                })
                .collect();
            let invalid: InvalidHypothesisRows = audit
                .cells()
                .filter(|cell| cell.state == CellState::Invalid)
                .map(|cell| (cell.class.clone(), cell.blocker.clone()))
                .collect();
            let hypotheses = best_by_class
                .into_values()
                .map(|cell| {
                    let mut hypothesis = EvidencedHypothesis::new(
                        cell.class.clone(),
                        format!("Test {} on {}", cell.class, cell.surface),
                        cell.impact,
                        cell.depth,
                        cell.oracle,
                    );
                    hypothesis.blocker = cell.blocker.clone();
                    hypothesis
                })
                .collect();
            (hypotheses, mirror, invalid)
        };
        // Drive the persistent hypothesis lifecycle from the same audit:
        // new gaps enter the set (existing entries keep their accumulated
        // evidence), and classes whose measurement proved Invalid are
        // marked insufficient with the blocker as the missing piece.
        {
            let mut set = self.hypothesis_set.write().await;
            for (class, surface, blocker) in &mirror {
                if set.get(class).is_none()
                    && let Some(vuln_class) = vulnerability_class_for_slug(class)
                {
                    let mut hypothesis = Hypothesis::new(
                        class.clone(),
                        format!("Test {class} on {surface}"),
                        vuln_class,
                        surface.clone(),
                        "gap audit: class is an open coverage gap on this surface".to_string(),
                    );
                    hypothesis.blocker = blocker.clone();
                    set.insert(hypothesis);
                }
            }
            for (class, blocker) in &invalid {
                set.mark_insufficient(
                    class,
                    vec![
                        blocker
                            .clone()
                            .unwrap_or_else(|| "measurement invalid".to_string()),
                    ],
                );
            }
        }
        let plan = self.plan_effort(hypotheses);
        if plan.ordered.is_empty() {
            return plan;
        }
        // Rank of each class in the plan, best first. A pending task
        // testing a top-10 class is pulled earlier by up to 10 bands,
        // scaled by rank.
        let mut ranks: HashMap<String, i64> = HashMap::new();
        for (rank, planned) in plan.ordered.iter().enumerate() {
            ranks.entry(planned.id.clone()).or_insert(rank as i64);
        }
        // The boost window scales with the plan, and the boost magnitude is
        // bounded independently.
        //
        // The window was a fixed top-10 when the plan carried the eleven
        // retrospective gap cells. Seeding the shipped universe makes the plan
        // ~47 classes, and a genuine high-value gap sits at rank 14 — outside a
        // fixed 10, so a Critical `sqli` task was never pulled earlier (measured:
        // ordered_len=47, sqli rank 14). Two thirds of the plan, floored at the
        // original ten, keeps every plausible high-value class in the window.
        // The magnitude stays capped at 10 so widening the window cannot collapse
        // many tasks to the same floor priority and re-introduce arbitrary
        // ordering among them.
        let window = (plan.ordered.len() * 2 / 3).max(10) as i64;
        let mut bases = self.base_priorities.write().await;
        let mut tasks = self.tasks.write().await;
        for task in tasks.values_mut() {
            if task.completed {
                continue;
            }
            let Some(class) = vuln_class_for_task(&task.id) else {
                continue;
            };
            let Some(rank) = ranks.get(&class) else {
                continue;
            };
            if *rank >= window {
                continue;
            }
            let base = *bases.entry(task.id.clone()).or_insert(task.priority);
            let boost = (window - rank).min(10);
            task.priority = (i64::from(base) - boost).clamp(0, i64::from(base)) as u32;
        }
        drop(tasks);
        drop(bases);
        // Grow the graph toward the class × asset matrix. `plan_followup_tasks`
        // only reacts to findings already produced, so a hunt that finds nothing
        // spawns nothing and closes with most classes never attempted — the
        // "surrender fast" failure. This adds a task per untried class per
        // discovered asset so coverage keeps expanding even when the current
        // wave yields no signal. Bounded per call (see the MAX_CLASS_MATRIX_*
        // constants); ids are deterministic, so no task duplicates.
        self.plan_class_matrix_tasks().await;
        plan
    }

    /// Run a probe block under a canary.
    ///
    /// `canary` is called twice (before and after) and must return `true` when a
    /// known-good request succeeded. If either call fails, every row is recorded
    /// `Invalid` — a dead session can never be mistaken for a clean negative.
    pub async fn probe_block<F, Fut, P, PFut>(
        &self,
        surface: &str,
        control_class: &str,
        canary: F,
        probe: P,
    ) -> CanaryVerdict
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = bool>,
        P: FnOnce() -> PFut,
        PFut: std::future::Future<Output = Vec<(String, ControlOutcome, String)>>,
    {
        if !self.should_probe(surface, control_class).await {
            return CanaryVerdict::NotIssued;
        }
        let before = canary().await;
        if !before {
            self.classify_control(
                surface,
                control_class,
                ControlOutcome::Invalid,
                "pre-probe canary failed; no probe dispatched",
            )
            .await;
            return CanaryVerdict::Invalid;
        }
        let rows = probe().await;
        let after = canary().await;
        let gate = {
            let mut gate = CanaryGate::new(surface);
            gate.record_before(before).record_after(after);
            gate
        };
        let verdict = gate.verdict();
        let mut ledger = self.control_ledger.write().await;
        let surfaces: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
        for row_surface in &surfaces {
            ledger.charge_attempt(row_surface, control_class);
        }
        gate.apply(&mut ledger, control_class, rows);
        let mut audit = self.gap_audit.write().await;
        for row_surface in surfaces {
            if let Some(cell) = audit.get(&row_surface, control_class).cloned() {
                audit.ingest_control(&ledger, cell);
            }
        }
        verdict
    }

    /// Coverage gaps, highest expected value first. Used for the report's
    /// limitations section and for the next pass's work queue.
    pub async fn coverage_gaps(&self) -> Vec<Gap> {
        self.gap_audit.read().await.gaps()
    }

    /// The limitations paragraph for the report, derived from the matrix.
    ///
    /// A report that claims full coverage while this paragraph lists gaps is
    /// inaccurate; callers should print it rather than writing coverage prose
    /// by hand.
    pub async fn coverage_limitations(&self) -> String {
        self.gap_audit.read().await.limitations_paragraph()
    }

    /// Cross-check the coverage matrix against the control ledger.
    ///
    /// Non-empty means the two records disagree — a broken measurement was
    /// absorbed as a clean result, or a candidate finding was recorded as a
    /// negative. Either is a defect in the evidence trail.
    pub async fn evidence_contradictions(&self) -> Vec<String> {
        let ledger = self.control_ledger.read().await;
        self.gap_audit.read().await.contradictions(&ledger)
    }

    /// Record an HTTP exchange that was actually observed.
    ///
    /// This is the ground truth proofs are checked against, so a finding whose
    /// exchange was never recorded here cannot be verified.
    pub async fn record_exchange(&self, exchange: HttpExchange) -> bool {
        let mut exchanges = self.observed_exchanges.write().await;
        if exchanges.iter().any(|e| e.matches_observed(&exchange)) {
            return false;
        }
        exchanges.push(exchange);
        true
    }

    /// Verify and record a finding's proof.
    ///
    /// Fail-closed: a proof that does not verify against the observed
    /// exchanges is **not** recorded, and the verdict is returned so the
    /// caller can report why. Nothing here can promote a candidate that
    /// pattern-matching produced.
    pub async fn record_verified_finding(
        &self,
        id: impl Into<String>,
        proof: ProofObject,
    ) -> ProofVerdict {
        let id = id.into();
        let verdict = {
            let exchanges = self.observed_exchanges.read().await;
            proof.verify_report_evidence(Some(&exchanges))
        };
        // Feed the verdict into the learning stats. Round 1 gave
        // `ActionOutcomeStats` a `record_verification` counter that no
        // code path ever called, so verification success rates were
        // structurally always zero; the gate is the one place a
        // verification outcome truly exists. Keyed separately from tool
        // names so priority adaptation (which looks stats up by tool)
        // is unaffected.
        {
            let mut outcomes = self.tool_outcomes.write().await;
            outcomes
                .entry("proof_verification".to_string())
                .or_default()
                .record_verification(verdict.verified);
        }
        if verdict.verified {
            self.verified_findings.write().await.insert(
                id.clone(),
                VerifiedFinding {
                    id,
                    observations: verdict.observations.clone(),
                    proof,
                },
            );
        }
        verdict
    }

    /// Number of findings that survived the evidence gate.
    pub async fn verified_finding_count(&self) -> usize {
        self.verified_findings.read().await.len()
    }

    /// A stable, ordered snapshot of the findings that survived the evidence
    /// gate, for the report. Sorted by id so the report is reproducible, and
    /// returned by value so the report does not hold a read lock while it
    /// renders. Only these may appear under "Confirmed findings" — a scanner
    /// candidate lives in `vulnerabilities`, never here.
    pub async fn verified_findings(&self) -> Vec<VerifiedFinding> {
        let findings = self.verified_findings.read().await;
        let mut ordered: Vec<VerifiedFinding> = findings.values().cloned().collect();
        ordered.sort_by(|a, b| a.id.cmp(&b.id));
        ordered
    }

    /// The I-13 coverage-checklist section for the run report.
    ///
    /// Maps this run's own records onto the shipped class checklist:
    /// a class counts as *tried* when an execution-coverage record
    /// names a task for it, and *confirmed* when a verified finding's
    /// id maps to it. Everything else stays not-tried and is rendered
    /// by name, so the report can never present an unexamined class
    /// as a clean one. Pure bookkeeping over recorded state — it runs
    /// no probes and invents no coverage.
    pub async fn coverage_checklist_section(&self) -> String {
        // One accounting implementation, shared with the stop decision and the
        // matrix planner. This used to be an inline copy that omitted the
        // gap-audit block, so a class closed by a control-ledger verdict
        // counted as reached for the stop decision but still rendered as
        // untouched in the report — two views of the same run disagreeing
        // about coverage, which is the one thing the checklist exists to
        // prevent.
        self.accounted_checklist().await.render_markdown()
    }

    /// Check if a tool is available and provide alternatives if not.
    ///
    /// Returns the tool to use (either the original or an alternative).
    /// This function probes the toolchain via the bug bounty doctor to find
    /// working alternatives when the preferred tool is missing.
    /// Results are cached to avoid repeated `which` calls.
    pub async fn resolve_tool(&self, tool: &str) -> String {
        use crate::alphacode_app_core::bugbounty_doctor::ToolStatus;
        use crate::alphacode_app_core::bugbounty_doctor::which;

        // Check cache first
        {
            let cache = self.tool_resolution_cache.read().await;
            if let Some(cached) = cache.get(tool) {
                crate::alphacode_logging::debug(&format!(
                    "Tool '{}' resolved from cache: {}",
                    tool, cached
                ));
                return cached.clone();
            }
        }

        let is_present = |name: &str| matches!(which(name), ToolStatus::Present { .. });
        let resolved = resolve_tool_with_availability(tool, is_present);

        if resolved != tool {
            crate::alphacode_logging::info(&format!(
                "Tool '{}' not found, using alternative '{}'",
                tool, resolved
            ));
        } else if !is_present(tool) {
            // No alternative anywhere on the chain: return the original name
            // and let the caller handle the failure gracefully.
            crate::alphacode_logging::warn(&format!(
                "Tool '{}' not found and no suitable alternative available",
                tool
            ));
        }

        // Cache the result (even failure) to avoid repeated probing.
        // `ensure_tools_installed` clears the cache after a successful
        // install, so a newly installed preferred tool is picked up instead
        // of the stale fallback.
        self.tool_resolution_cache
            .write()
            .await
            .insert(tool.to_string(), resolved.clone());
        resolved
    }

    /// Ensure all required tools are installed, auto-installing if possible.
    ///
    /// Goes through [`bugbounty_install::install_all`] rather than calling
    /// `plan_for` + `install_one` directly. The direct form bypassed the
    /// install module's stated safety contract — "callers must pass an explicit
    /// allow-list" — and would shell out to `go install` / `pipx install` for
    /// any name a task happened to carry, without checking it was a known tool.
    /// `install_all` constrains resolution to `TOOL_SPECS` and reports anything
    /// unrecognised as [`InstallOutcome::Skipped`] rather than dropping it.
    pub async fn ensure_tools_installed(&self) {
        use crate::alphacode_app_core::bugbounty_install::install_all;

        // Get list of tools used by tasks
        let tools: HashSet<String> = {
            let tasks = self.tasks.read().await;
            tasks.values().map(|t| t.tool.clone()).collect()
        };

        // Deterministic order: a HashSet iterates in randomized order per
        // process, which makes the install log unreproducible between runs.
        let mut requested: Vec<String> = tools.into_iter().collect();
        requested.sort();

        let mut any_installed = false;
        for (tool, outcome) in install_all(&requested).await {
            match outcome {
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::AlreadyPresent { .. } => {}
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::Installed { .. } => {
                        crate::alphacode_logging::info(&format!("Auto-installed tool: {}", tool));
                        any_installed = true;
                    }
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::InstalledButNotOnPath { hint, .. } => {
                        crate::alphacode_logging::warn(&format!("Tool {} installed but not on PATH: {}", tool, hint));
                    }
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::Failed { output } => {
                        crate::alphacode_logging::warn(&format!("Failed to install tool {}: {}", tool, output));
                    }
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::MissingPrerequisite { needed, hint } => {
                        crate::alphacode_logging::warn(&format!("Cannot install tool {}: missing prerequisite {}, {}", tool, needed, hint));
                    }
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::Skipped { reason } => {
                        crate::alphacode_logging::debug(&format!("Skipped installing tool {}: {}", tool, reason));
                    }
                    crate::alphacode_app_core::bugbounty_install::InstallOutcome::TimedOut => {
                        crate::alphacode_logging::warn(&format!("Timed out installing tool: {}", tool));
                    }
            }
        }
        if any_installed {
            // Resolutions cached before the install may point at a fallback
            // even though the preferred tool is now available; drop them so
            // the next `resolve_tool` call re-probes.
            self.tool_resolution_cache.write().await.clear();
        }
    }

    /// Initialize the orchestrator with default tasks for the target.
    ///
    /// The plan is built from the target's classified profile: domain
    /// tools receive the recon domain (never the raw target string,
    /// which for a URL target is not a domain at all), steps the shape
    /// makes meaningless are recorded in `skipped_plan_steps` instead of
    /// being inserted to fail, and the seed URL is recorded up front so
    /// surface hydration always has the target itself to start from.
    pub async fn initialize(&self) -> Result<()> {
        {
            let mut audit = self.gap_audit.write().await;
            audit.plan_surface(&self.target);
            // Seed the full shipped class universe, not only the eleven
            // retrospective cells `plan_surface` carries. Without this the
            // audit matrix omits most classes (graphql, request-smuggling,
            // race-condition, passkeys, sensitive-data-exposure, ...), so they
            // never appear as gaps and the hunt can close the surface with them
            // untried.
            audit.plan_surface_classes(&self.target);
        }
        let profile = self.target_profile.clone();
        let domain_recon = profile.domain_recon_applicable;
        let recon_domain = profile.recon_domain.clone().unwrap_or_default();
        {
            let mut skipped = self.skipped_plan_steps.write().await;
            *skipped = plan_skips(&profile);
        }
        let mut tasks = self.tasks.write().await;

        // Phase 1: Reconnaissance (domain-shaped steps only when the
        // target has a domain to enumerate)
        if domain_recon {
            tasks.insert(
                "recon_subfinder".to_string(),
                BountyTask {
                    id: "recon_subfinder".to_string(),
                    name: "Subdomain Enumeration (subfinder)".to_string(),
                    description: "Passive subdomain enumeration using subfinder".to_string(),
                    tool: "subfinder".to_string(),
                    params: serde_json::json!({"domain": recon_domain, "all": true}),
                    phase: BountyPhase::Reconnaissance,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 1,
                    estimated_duration: 120,
                    retry_count: 0,
                    max_retries: 3,
                },
            );

            tasks.insert(
                "recon_amass".to_string(),
                BountyTask {
                    id: "recon_amass".to_string(),
                    name: "Subdomain Enumeration (amass)".to_string(),
                    description: "In-depth subdomain enumeration using amass".to_string(),
                    tool: "amass".to_string(),
                    params: serde_json::json!({"domain": recon_domain, "passive": true}),
                    phase: BountyPhase::Reconnaissance,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 2,
                    estimated_duration: 300,
                    retry_count: 0,
                    max_retries: 3,
                },
            );

            tasks.insert(
                "recon_assetfinder".to_string(),
                BountyTask {
                    id: "recon_assetfinder".to_string(),
                    name: "Asset Discovery (assetfinder)".to_string(),
                    description: "Find related domains and subdomains".to_string(),
                    tool: "assetfinder".to_string(),
                    params: serde_json::json!({"domain": recon_domain}),
                    phase: BountyPhase::Reconnaissance,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 3,
                    estimated_duration: 60,
                    retry_count: 0,
                    max_retries: 3,
                },
            );
        }

        // Dependencies the surface phase may legitimately wait on: the
        // recon steps that were actually planned for this target shape.
        let recon_deps: Vec<String> = if domain_recon {
            vec!["recon_subfinder".to_string(), "recon_amass".to_string()]
        } else {
            Vec::new()
        };

        tasks.insert(
            "recon_dnsx".to_string(),
            BountyTask {
                id: "recon_dnsx".to_string(),
                name: "DNS Enumeration (dnsx)".to_string(),
                description: "DNS record enumeration and resolution".to_string(),
                tool: "dnsx".to_string(),
                params: serde_json::json!({"domain": profile.dns_host}),
                phase: BountyPhase::Reconnaissance,
                completed: false,
                result: None,
                dependencies: vec![],
                priority: 4,
                estimated_duration: 60,
                retry_count: 0,
                max_retries: 3,
            },
        );

        if domain_recon {
            let mut dns_watch = tasks["recon_dnsx"].clone();
            dns_watch.id = "surface_dns_watch".into();
            dns_watch.name = "DNS watch over discovered in-scope hosts".into();
            dns_watch.phase = BountyPhase::AttackSurfaceMapping;
            dns_watch.dependencies = recon_deps.clone();
            tasks.insert(dns_watch.id.clone(), dns_watch);
        }

        // Phase 2: Attack Surface Mapping
        tasks.insert(
            "surface_httpx".to_string(),
            BountyTask {
                id: "surface_httpx".to_string(),
                name: "HTTP Probing (httpx)".to_string(),
                description: "Probe discovered subdomains for live HTTP services".to_string(),
                tool: "httpx".to_string(),
                params: serde_json::json!({"targets": [], "title": true, "tech_detect": true, "status_codes": true}),
                phase: BountyPhase::AttackSurfaceMapping,
                completed: false,
                result: None,
                dependencies: recon_deps.clone(),
                priority: 1,
                estimated_duration: 120,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "surface_katana".to_string(),
            BountyTask {
                id: "surface_katana".to_string(),
                name: "Web Crawling (katana)".to_string(),
                description: "Crawl live hosts to discover URLs and endpoints".to_string(),
                tool: "katana".to_string(),
                params: serde_json::json!({"url": [], "depth": 3, "js_crawl": true}),
                phase: BountyPhase::AttackSurfaceMapping,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 2,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        if domain_recon {
            tasks.insert(
                "surface_gau".to_string(),
                BountyTask {
                    id: "surface_gau".to_string(),
                    name: "URL Discovery (gau)".to_string(),
                    description: "Get all URLs from Wayback Machine, Common Crawl, OTX".to_string(),
                    tool: "gau".to_string(),
                    params: serde_json::json!({"domain": recon_domain}),
                    phase: BountyPhase::AttackSurfaceMapping,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 3,
                    estimated_duration: 120,
                    retry_count: 0,
                    max_retries: 3,
                },
            );

            tasks.insert(
                "surface_waybackurls".to_string(),
                BountyTask {
                    id: "surface_waybackurls".to_string(),
                    name: "Wayback URLs (waybackurls)".to_string(),
                    description: "Pull URLs from Wayback Machine".to_string(),
                    tool: "waybackurls".to_string(),
                    params: serde_json::json!({"domain": recon_domain}),
                    phase: BountyPhase::AttackSurfaceMapping,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 4,
                    estimated_duration: 60,
                    retry_count: 0,
                    max_retries: 3,
                },
            );
        }

        tasks.insert(
            "surface_feroxbuster".to_string(),
            BountyTask {
                id: "surface_feroxbuster".to_string(),
                name: "Content Discovery (feroxbuster)".to_string(),
                description: "Discover hidden directories and files".to_string(),
                tool: "feroxbuster".to_string(),
                params: serde_json::json!({"url": [], "recursive": true, "depth": 3}),
                phase: BountyPhase::AttackSurfaceMapping,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 5,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        // Phase 3: Vulnerability Discovery
        tasks.insert(
            "vuln_nuclei".to_string(),
            BountyTask {
                id: "vuln_nuclei".to_string(),
                name: "Template Scanning (nuclei)".to_string(),
                description: "Scan for known vulnerabilities using nuclei templates".to_string(),
                tool: "nuclei".to_string(),
                params: serde_json::json!({"target": [], "severity": "critical,high,medium"}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 1,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "vuln_nikto".to_string(),
            BountyTask {
                id: "vuln_nikto".to_string(),
                name: "Web Server Scanning (nikto)".to_string(),
                description: "Scan for known web server vulnerabilities".to_string(),
                tool: "nikto".to_string(),
                params: serde_json::json!({"url": []}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 2,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "vuln_dalfox".to_string(),
            BountyTask {
                id: "vuln_dalfox".to_string(),
                name: "XSS Scanning (dalfox)".to_string(),
                description: "Scan for XSS vulnerabilities".to_string(),
                tool: "dalfox".to_string(),
                params: serde_json::json!({"url": []}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_katana".to_string()],
                priority: 3,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "vuln_corsy".to_string(),
            BountyTask {
                id: "vuln_corsy".to_string(),
                name: "CORS Scanning (corsy)".to_string(),
                description: "Scan for CORS misconfigurations".to_string(),
                tool: "corsy".to_string(),
                params: serde_json::json!({"url": []}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 4,
                estimated_duration: 120,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "vuln_crlfuzz".to_string(),
            BountyTask {
                id: "vuln_crlfuzz".to_string(),
                name: "CRLF Scanning (crlfuzz)".to_string(),
                description: "Scan for CRLF injection vulnerabilities".to_string(),
                tool: "crlfuzz".to_string(),
                params: serde_json::json!({"url": []}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 5,
                estimated_duration: 120,
                retry_count: 0,
                max_retries: 3,
            },
        );

        // Phase 4: Exploitation
        tasks.insert(
            "exploit_sqlmap".to_string(),
            BountyTask {
                id: "exploit_sqlmap".to_string(),
                name: "SQL Injection (sqlmap)".to_string(),
                description: "Test for SQL injection vulnerabilities".to_string(),
                tool: "sqlmap".to_string(),
                params: serde_json::json!({"url": [], "batch": true, "level": 2, "risk": 2}),
                phase: BountyPhase::Exploitation,
                completed: false,
                result: None,
                dependencies: vec!["surface_katana".to_string()],
                priority: 1,
                estimated_duration: 600,
                retry_count: 0,
                max_retries: 3,
            },
        );

        tasks.insert(
            "exploit_gobuster".to_string(),
            BountyTask {
                id: "exploit_gobuster".to_string(),
                name: "Directory Bruteforce (gobuster)".to_string(),
                description: "Brute force directories and files".to_string(),
                tool: "gobuster".to_string(),
                params: serde_json::json!({"url": [], "mode": "dir"}),
                phase: BountyPhase::Exploitation,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 2,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 3,
            },
        );

        // --- coverage expansion -------------------------------------------
        //
        // Breadth is only safe once findings have to survive the evidence
        // gate: a wider sweep now produces verifiable results or nothing,
        // rather than multiplying unverifiable speculation. These tasks widen
        // *evidence* coverage — more endpoints, more parameters, and the
        // auth-state matrix that the baseline differential depends on.

        tasks.insert(
            "surface_ffuf_params".to_string(),
            BountyTask {
                id: "surface_ffuf_params".to_string(),
                name: "Parameter Discovery (ffuf)".to_string(),
                description: "Enumerate query parameters on discovered endpoints"
                    .to_string(),
                tool: "ffuf".to_string(),
                params: serde_json::json!({"url": [], "matcher": {"status": [200, 301, 302, 403, 500]}}),
                phase: BountyPhase::AttackSurfaceMapping,
                completed: false,
                result: None,
                dependencies: vec!["surface_katana".to_string()],
                priority: 6,
                estimated_duration: 600,
                retry_count: 0,
                max_retries: 2,
            },
        );

        tasks.insert(
            "exploit_ffuf_fuzz".to_string(),
            BountyTask {
                id: "exploit_ffuf_fuzz".to_string(),
                name: "Parameter Fuzzing (ffuf)".to_string(),
                description: "Fuzz discovered parameters for injection and traversal"
                    .to_string(),
                tool: "ffuf".to_string(),
                params: serde_json::json!({"url": [], "matcher": {"status": [200, 500]}, "sizes": true}),
                phase: BountyPhase::Exploitation,
                completed: false,
                result: None,
                dependencies: vec!["surface_ffuf_params".to_string()],
                priority: 3,
                estimated_duration: 900,
                retry_count: 0,
                max_retries: 2,
            },
        );

        tasks.insert(
            "matrix_auth_states".to_string(),
            BountyTask {
                id: "matrix_auth_states".to_string(),
                name: "Auth-state Baseline Matrix".to_string(),
                description: "Capture each sensitive endpoint unauthenticated, \
                              as a low-privilege user, and as an administrator, \
                              to establish the baseline the differential check needs"
                    .to_string(),
                tool: "httpx".to_string(),
                params: serde_json::json!({"url": [], "status_codes": true, "auth_matrix": true}),
                phase: BountyPhase::VulnerabilityDiscovery,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 6,
                estimated_duration: 180,
                retry_count: 0,
                max_retries: 2,
            },
        );

        tasks.insert(
            "surface_gospider".to_string(),
            BountyTask {
                id: "surface_gospider".to_string(),
                name: "Crawling with JS endpoints (gospider)".to_string(),
                description: "Crawl for endpoints missed by static crawling".to_string(),
                tool: "gospider".to_string(),
                params: serde_json::json!({"url": [], "js": true, "sitemap": true}),
                phase: BountyPhase::AttackSurfaceMapping,
                completed: false,
                result: None,
                dependencies: vec!["surface_httpx".to_string()],
                priority: 7,
                estimated_duration: 300,
                retry_count: 0,
                max_retries: 2,
            },
        );

        // Tool-availability binding is *not* applied here. `initialize` is a
        // pure function of the target: it must build the same plan (and the
        // same task set) on every host, independent of which recon tools
        // happen to be installed. Binding belongs to the run entry points
        // (see [`Self::bind_tool_availability`]) so the plan itself stays
        // deterministic and testable.
        drop(tasks);
        // The seed: the target's own root URL is in the URL accumulator
        // from the start, so surface hydration has a starting point even
        // before — or entirely without — subdomain discovery. The
        // workflow previously never recorded it, which is why a target
        // whose recon produced nothing left every crawler and scanner
        // with an empty input set.
        self.record_url(profile.root_url.clone()).await;
        Ok(())
    }

    /// Repair a restored plan against the current target profile.
    ///
    /// `--resume` restores the task graph from `state.json` verbatim.
    /// A state file written before target classification existed (or by
    /// a run whose plan was built for a different understanding of the
    /// target) replays the dead plan exactly: the v1.1.36 loopback
    /// state's resume re-printed the summary and exited
    /// `tasks_remaining` without running anything, because the restored
    /// graph still fed a URL to the domain tools and starved the rest.
    /// Repair drops not-yet-completed tasks the current profile would
    /// never plan, un-links dependents from removed tasks, refreshes
    /// the recorded skips, and re-seeds the root URL. Completed tasks
    /// are history and are never rewritten.
    ///
    /// Returns the ids of the tasks removed.
    pub async fn repair_plan_for_profile(&self) -> Vec<String> {
        let skips = plan_skips(&self.target_profile);
        let skip_ids: HashSet<&str> = skips.iter().map(|step| step.task_id.as_str()).collect();
        let mut removed: Vec<String> = Vec::new();
        if !skip_ids.is_empty() {
            let mut tasks = self.tasks.write().await;
            let doomed: Vec<String> = tasks
                .values()
                .filter(|task| !task.completed && skip_ids.contains(task.id.as_str()))
                .map(|task| task.id.clone())
                .collect();
            for id in &doomed {
                tasks.remove(id);
            }
            if !doomed.is_empty() {
                let surviving: HashSet<String> = tasks.keys().cloned().collect();
                for task in tasks.values_mut() {
                    task.dependencies
                        .retain(|dep| surviving.contains(dep.as_str()));
                }
            }
            removed = doomed;
        }
        // Tool-availability binding is applied by the run entry points, not
        // here: `repair_plan_for_profile` keeps the same host-independent
        // contract as `initialize` (profile skips only), so a restored plan
        // can be tested without depending on the machine's installed tools.
        *self.skipped_plan_steps.write().await = skips;
        self.record_url(self.target_profile.root_url.clone()).await;
        removed.sort();
        removed
    }

    /// Remove from the plan every not-yet-completed task whose tool — and
    /// entire fallback chain — is missing on this host, recording each as a
    /// skipped step and un-linking its dependents.
    ///
    /// This is the plan-time half of tool-availability binding. It is a
    /// no-op on a host with the tools installed, and on a plan built by
    /// [`Self::initialize`] it is the *only* step that depends on the host.
    /// Call it from the run entry points (before executing a fresh plan, and
    /// when resuming a plan that may predate an uninstall), never from
    /// `initialize`/`repair_plan_for_profile`, so plan construction stays a
    /// pure function of the target and the plan stays testable.
    ///
    /// Returns the ids of the tasks removed, sorted.
    pub async fn bind_tool_availability(&self) -> Vec<String> {
        let mut tasks = self.tasks.write().await;
        let availability_skips = tool_availability_skips(&tasks, doctor_is_present);
        let mut removed: Vec<String> = Vec::new();
        if !availability_skips.is_empty() {
            for step in &availability_skips {
                tasks.remove(&step.task_id);
                removed.push(step.task_id.clone());
            }
            let surviving: HashSet<String> = tasks.keys().cloned().collect();
            for task in tasks.values_mut() {
                task.dependencies
                    .retain(|dep| surviving.contains(dep.as_str()));
            }
        }
        drop(tasks);
        if !availability_skips.is_empty() {
            self.skipped_plan_steps
                .write()
                .await
                .extend(availability_skips);
        }
        removed.sort();
        removed
    }

    /// Get all tasks for a specific phase.
    pub async fn get_tasks_for_phase(&self, phase: BountyPhase) -> Vec<BountyTask> {
        let tasks = self.tasks.read().await;
        let mut phase_tasks: Vec<_> = tasks
            .values()
            // Agent-directed work never runs in the headless probe loop, so it
            // must not be counted as pending: the phase loop drains this list,
            // and a task it can never execute is a permanent "still pending".
            .filter(|t| t.phase == phase && !is_agent_directed_task_tool(&t.tool))
            .cloned()
            .collect();
        phase_tasks.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        phase_tasks
    }

    /// Get all pending *probe* tasks.
    ///
    /// Agent-directed work is deliberately excluded: it is not a scanner job
    /// waiting for a binary, so reporting it as a pending probe would read as
    /// runnable work that never runs. It is published separately by
    /// [`Self::agent_worklist`].
    pub async fn get_pending_tasks(&self) -> Vec<BountyTask> {
        let tasks = self.tasks.read().await;
        tasks
            .values()
            .filter(|t| !t.completed && !is_agent_directed_task_tool(&t.tool))
            .cloned()
            .collect()
    }

    /// Get all completed tasks.
    pub async fn get_completed_tasks(&self) -> Vec<BountyTask> {
        let tasks = self.tasks.read().await;
        tasks.values().filter(|t| t.completed).cloned().collect()
    }

    // ---------------------------------------------------------------------
    // Result accumulation
    //
    // `get_summary` reports counts from these five collections, but nothing
    // ever wrote to them: they were constructed empty and only ever read, so
    // every summary reported 0 subdomains / 0 URLs / 0 findings no matter how
    // much recon had actually run. The collectors below are fed from
    // `complete_task`, which is the single point where a successful task
    // result lands.
    // ---------------------------------------------------------------------

    /// Record one discovered subdomain. Returns `true` if it was new.
    pub async fn record_subdomain(&self, subdomain: impl Into<String>) -> bool {
        let subdomain = subdomain.into().trim().to_ascii_lowercase();
        if subdomain.is_empty() {
            return false;
        }
        self.intelligence
            .write()
            .await
            .discover(&subdomain, "inventory");
        self.subdomains.write().await.insert(subdomain)
    }

    /// Record one discovered URL. Returns `true` if it was new.
    pub async fn record_url(&self, url: impl Into<String>) -> bool {
        let url = url.into().trim().to_string();
        if url.is_empty() {
            return false;
        }
        self.intelligence.write().await.discover(&url, "inventory");
        self.urls.write().await.insert(url)
    }

    /// Record an open port. Returns `true` if it was new.
    pub async fn record_port(&self, port: u16) -> bool {
        self.ports.write().await.insert(port)
    }

    /// Record a service, e.g. `("example.com:443", "nginx")`. Returns `true` if new.
    pub async fn record_service(
        &self,
        host: impl Into<String>,
        service: impl Into<String>,
    ) -> bool {
        // `HashMap::insert` returns the *previous* value, so `is_none()` is
        // what "this was new" means.
        self.services
            .write()
            .await
            .insert(host.into(), service.into())
            .is_none()
    }

    /// Record a vulnerability keyed by its identifier. Returns `true` if new.
    pub async fn record_vulnerability(
        &self,
        id: impl Into<String>,
        detail: impl Into<String>,
    ) -> bool {
        self.vulnerabilities
            .write()
            .await
            .insert(id.into(), detail.into())
            .is_none()
    }

    /// Parse a finished tool's stdout into the accumulators.
    ///
    /// The recon tools all emit newline-delimited results, so this is a
    /// line-oriented ingest rather than a structured parse. Unrecognised and
    /// non-parseable lines are ignored: a summary that under-reports is better
    /// than one that fills up with usage banners and error text.
    pub async fn ingest_tool_output(&self, tool: &str, output: &str) {
        let tool = tool.to_ascii_lowercase();
        for raw in output.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with("[coverage]") {
                continue;
            }
            // Skip anything that is obviously not a result.
            if line.starts_with('[') && line.contains("INF]") {
                continue;
            }
            let candidate = line.split_whitespace().next().unwrap_or_default();
            if is_hostname(candidate)
                || candidate.starts_with("http://")
                || candidate.starts_with("https://")
            {
                self.intelligence.write().await.discover(candidate, &tool);
            }
            match tool.as_str() {
                "subfinder" => {
                    if is_hostname(line) {
                        self.record_subdomain(line).await;
                    }
                }
                "assetfinder" => {
                    if is_hostname(line) {
                        self.record_subdomain(line).await;
                    }
                }
                "amass" => {
                    // amass emits indented subdomains under section headers.
                    if is_hostname(line) {
                        self.record_subdomain(line).await;
                    }
                }
                "gau" | "waybackurls" | "katana" | "hakrawler" | "gospider" | "gospiderx"
                | "urls" => {
                    if line.starts_with("http://") || line.starts_with("https://") {
                        self.record_url(line).await;
                    }
                }
                "httpx" | "httprobe" | "unfurl" => {
                    // httpx emits real URLs; a bare `host:port` line still
                    // yields the port and service, but must not be recorded in
                    // `urls`, which is meant to hold URLs.
                    if line.starts_with("http://") || line.starts_with("https://") {
                        self.record_url(line).await;
                    }
                    if let Some((host, port)) = split_host_port(line) {
                        self.record_port(port).await;
                        self.record_service(host, "http").await;
                    } else if is_hostname(line) {
                        self.record_subdomain(line).await;
                    }
                }
                "naabu" | "nmap" => {
                    if let Some(port) = parse_port(line) {
                        self.record_port(port).await;
                    }
                }
                "nuclei" | "nikto" | "sqlmap" | "dalfox" | "corsy" | "crlfuzz" => {
                    if is_vulnerability_line(line) {
                        use sha2::{Digest, Sha256};
                        // Content identity is stable across retries and parallel
                        // completions; a collection length is neither.
                        let digest = hex::encode(Sha256::digest(line.as_bytes()));
                        // Scanner signals become discovered leads, never validated findings.
                        if let Some(target) = line.split_whitespace().find(|part| {
                            part.starts_with("https://") || part.starts_with("http://")
                        }) {
                            let mut intelligence = self.intelligence.write().await;
                            if let Some(asset) = intelligence.discover(target, &tool) {
                                let _ = intelligence.propose(
                                    &asset,
                                    "scanner_signal",
                                    &format!(
                                        "Independent verification required for {tool}:{digest}"
                                    ),
                                );
                            }
                        }
                        self.record_vulnerability(
                            format!("{tool}:{digest}"),
                            crate::alphacode_core::util::truncate_str(line, 300).to_string(),
                        )
                        .await;
                    }
                }
                _ => {}
            }
        }
    }

    /// Record one executor attempt, superseding any earlier attempt of the same
    /// task on the same target.
    ///
    /// A retry produces a fresh audit for an existing `(target, task_id)` pair.
    /// Keeping the older record alongside it would report the hunt as
    /// `CoverageIncomplete` forever, because [`TaskCoverage::is_partial`] scans
    /// every historical attempt: `stop_decision` and the dashboard would both
    /// keep surfacing a gap that the successful retry had already closed. Only
    /// the latest attempt describes the current coverage state, so the older
    /// ones are replaced rather than accumulated.
    pub async fn record_attempt(&self, coverage: TaskCoverage) {
        let mut attempts = self.execution_coverage.write().await;
        let superseded: Vec<usize> = attempts
            .iter()
            .enumerate()
            .filter(|(_, prior)| {
                prior.target == coverage.target && prior.task_id == coverage.task_id
            })
            .map(|(index, _)| index)
            .collect();
        for index in superseded.into_iter().rev() {
            attempts.remove(index);
        }
        attempts.push(coverage);
    }

    /// Mark a task as completed and fold its output into the accumulators.
    pub async fn complete_task(&self, task_id: &str, result: String) -> Result<()> {
        // The `write` guard is released before ingesting: `ingest_tool_output`
        // takes read locks on the accumulators, and holding this one across
        // those awaits would serialise every completion behind the slowest
        // parse.
        // Validate the id and set both fields under a single write guard, then
        // release it before ingesting: `ingest_tool_output` takes read locks on
        // the accumulators, and holding the tasks lock across those awaits would
        // serialise every completion behind the slowest parse. `result` is
        // cloned for storage so the original stays owned here.
        let tool = {
            let mut tasks = self.tasks.write().await;
            let task = tasks.get_mut(task_id).ok_or_else(|| {
                anyhow::Error::new(BountyError::prerequisite_not_met(
                    task_id,
                    "unknown task: it was never registered or has been removed",
                ))
            })?;
            task.completed = true;
            task.result = Some(result.clone());
            // A task that eventually succeeded has no outstanding retry debt.
            // Leaving the counter at the limit would make the run report an
            // exhausted budget it did not actually spend.
            task.retry_count = 0;
            task.tool.clone()
        };
        self.ingest_tool_output(&tool, &result).await;
        // A task that eventually succeeded has no outstanding terminal
        // failure: an earlier attempt may have been recorded terminal
        // before a later wave (new evidence, new fingerprint) re-ran it.
        self.terminal_task_failures.write().await.remove(task_id);
        Ok(())
    }

    /// Record the output of a task whose coverage is *incomplete*.
    ///
    /// The observations are ingested exactly like a completion (dependents
    /// and later phases still learn from the calls that did run), but the
    /// task is deliberately NOT marked completed: it must not satisfy
    /// dependencies, and a resumed run re-executes it so the deferred and
    /// failed inputs are actually attempted. Before this existed, a task
    /// with any successful call completed unconditionally, so a fan-out
    /// that tested 3 of 40 inputs unlocked its dependents and was skipped
    /// forever on resume.
    pub async fn record_partial_task(&self, task_id: &str, result: String) -> Result<()> {
        let tool = {
            let mut tasks = self.tasks.write().await;
            let task = tasks.get_mut(task_id).ok_or_else(|| {
                anyhow::Error::new(BountyError::prerequisite_not_met(
                    task_id,
                    "unknown task: it was never registered or has been removed",
                ))
            })?;
            task.result = Some(result.clone());
            task.tool.clone()
        };
        self.ingest_tool_output(&tool, &result).await;
        Ok(())
    }

    /// Re-queue the tasks whose coverage journals are incomplete, so a
    /// resumed run actually re-runs them instead of reporting the same
    /// gap forever.
    ///
    /// Candidates are the tasks whose latest journaled attempt
    /// [`TaskCoverage::is_partial`] — interrupted, failed or deferred
    /// inputs, omitted lines, truncated output. A candidate that is
    /// already incomplete stays incomplete; a candidate that completed
    /// despite a partial journal is reset (`completed = false`, result
    /// and retry budget cleared) so the phase loop re-runs it whole:
    /// per-input resume is not possible — the executor hydrates the
    /// full input set — so whole-task retest is the unit. A fresh
    /// attempt supersedes the partial journal via `record_attempt`.
    ///
    /// A candidate is skipped when a follow-up task already covers it:
    /// an existing `followup_*` task that lists the candidate as a
    /// dependency, or whose `derived_from` finding names the
    /// candidate's vuln class. Cross-actor authorization gaps are NOT
    /// retest candidates here — `plan_followup_tasks` already spawns
    /// the peer-actor retest for those.
    ///
    /// Returns the ids that were (re-)queued.
    pub async fn retest_incomplete_tasks(&self) -> Vec<String> {
        let partial_tasks: std::collections::HashSet<String> = {
            let coverage = self.execution_coverage.read().await;
            coverage
                .iter()
                .filter(|attempt| attempt.is_partial())
                .map(|attempt| attempt.task_id.clone())
                .collect()
        };
        if partial_tasks.is_empty() {
            return Vec::new();
        }
        // Snapshot the follow-ups before taking the tasks write lock:
        // (dependencies, derived_from finding id) per follow-up task.
        let followups: Vec<(Vec<String>, Option<String>)> = {
            let tasks = self.tasks.read().await;
            tasks
                .values()
                .filter(|task| task.id.starts_with("followup_"))
                .map(|task| {
                    (
                        task.dependencies.clone(),
                        task.params
                            .get("derived_from")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string),
                    )
                })
                .collect()
        };
        let vulns = self.vulnerabilities.read().await;
        let mut tasks = self.tasks.write().await;
        let mut requeued = Vec::new();
        for task_id in &partial_tasks {
            let Some(task) = tasks.get_mut(task_id) else {
                continue;
            };
            let class = vuln_class_for_task(task_id);
            let covered = followups.iter().any(|(dependencies, derived_from)| {
                dependencies.iter().any(|dep| dep == task_id)
                    || derived_from.as_ref().is_some_and(|derived| {
                        class.as_ref().is_some_and(|class| {
                            let haystack = vulns
                                .get(derived)
                                .cloned()
                                .unwrap_or_else(|| derived.clone());
                            haystack.to_lowercase().contains(class.as_str())
                        })
                    })
            });
            if covered {
                continue;
            }
            task.completed = false;
            task.result = None;
            task.retry_count = 0;
            requeued.push(task_id.clone());
        }
        requeued.sort();
        requeued
    }

    /// Get the current phase.
    pub async fn get_current_phase(&self) -> BountyPhase {
        *self.current_phase.read().await
    }

    /// Advance to the next phase.
    pub async fn advance_phase(&self) -> Result<()> {
        let mut phase = self.current_phase.write().await;
        if let Some(next) = phase.next() {
            *phase = next;
        }
        Ok(())
    }

    /// Get a summary of the orchestrator state.
    ///
    /// Takes all six read locks concurrently via `tokio::join!` rather than
    /// awaiting them one at a time; a sequential chain would hold each
    /// guard across the wait for the next.
    pub async fn get_summary(&self) -> OrchestratorSummary {
        let (
            tasks,
            subdomains,
            urls,
            vulnerabilities,
            verified,
            ports,
            services,
            current_phase,
            exchanges,
        ) = tokio::join!(
            self.tasks.read(),
            self.subdomains.read(),
            self.urls.read(),
            self.vulnerabilities.read(),
            self.verified_findings.read(),
            self.ports.read(),
            self.services.read(),
            self.current_phase.read(),
            self.observed_exchanges.read(),
        );
        let current_phase = *current_phase;
        let coverage = self.execution_coverage.read().await;
        let partial_task_attempts = coverage
            .iter()
            .filter(|attempt| attempt.is_partial())
            .count();
        let deferred_tool_calls = coverage
            .iter()
            .map(|attempt| attempt.deferred_input_indices.len())
            .sum();

        // Probe counts only: agent-directed jobs never complete in this loop,
        // so including them made every report claim outstanding work forever
        // even after the executable queue drained. They are surfaced by the
        // coverage checklist and `agent_worklist`, not as pending probes.
        let total_tasks = tasks
            .values()
            .filter(|t| !is_agent_directed_task_tool(&t.tool))
            .count();
        let completed_tasks = tasks
            .values()
            .filter(|t| t.completed && !is_agent_directed_task_tool(&t.tool))
            .count();
        let pending_tasks = total_tasks - completed_tasks;

        OrchestratorSummary {
            target: self.target.clone(),
            current_phase,
            total_tasks,
            completed_tasks,
            pending_tasks,
            subdomains_found: subdomains.len(),
            urls_found: urls.len(),
            vulnerabilities_found: vulnerabilities.len(),
            verified_findings_found: verified.len(),
            exchanges_observed: exchanges.len(),
            ports_found: ports.len(),
            services_found: services.len(),
            partial_task_attempts,
            deferred_tool_calls,
        }
    }

    /// Decide whether the hunt should continue, and say why.
    ///
    /// This replaces stopping on a timer. The decision comes from state, not
    /// elapsed time:
    ///
    /// * runnable surface remains -> `Continue`
    /// * tasks remain but none can run -> `Blocked`
    /// * nothing remains and the last stretch yielded nothing new ->
    ///   `NoNewSignal`
    /// * nothing remains -> `SurfaceExhausted`
    ///
    /// `dried_up_turns` counts consecutive completed turns that produced no
    /// new subdomains, URLs, exchanges or candidates.
    ///
    /// Note the ordering: `NoNewSignal` is only reachable once the surface is
    /// actually gone. An early dry patch while work is still runnable reports
    /// `Continue`, so "no new signal" can never be used to give up early — which
    /// is the failure mode this is meant to replace.
    pub async fn stop_decision(&self, dried_up_turns: u32) -> StopReason {
        let pending = {
            let tasks = self.tasks.read().await;
            // Agent-directed jobs are a checklist for the reasoning agent, not
            // runnable probes, and nothing completes them from this loop. Counting
            // them here kept `pending` above zero forever, so the probe queue
            // could drain and the decision would still report `Blocked` instead
            // of reaching the coverage checks below.
            tasks
                .values()
                .filter(|t| !t.completed && !is_agent_directed_task_tool(&t.tool))
                .count()
        };
        if pending == 0 {
            // An exhausted scanner queue cannot silently close unresolved
            // investigations. Preserve an explicit disposition for the operator.
            {
                use crate::alphacode_security_core::investigation::InvestigationStatus;
                let intelligence = self.intelligence.read().await;
                let mut has_blocked = false;
                for lead in intelligence.leads().values() {
                    match lead.status {
                        InvestigationStatus::Discovered
                        | InvestigationStatus::Hypothesized
                        | InvestigationStatus::Investigating
                        | InvestigationStatus::Supported
                        | InvestigationStatus::Inconclusive => {
                            return StopReason::CoverageIncomplete;
                        }
                        InvestigationStatus::Blocked | InvestigationStatus::Paused => {
                            has_blocked = true;
                        }
                        InvestigationStatus::Validated | InvestigationStatus::Rejected => {}
                    }
                }
                if has_blocked {
                    return StopReason::Blocked;
                }
            }
            if self
                .execution_coverage
                .read()
                .await
                .iter()
                .any(TaskCoverage::is_partial)
            {
                return StopReason::CoverageIncomplete;
            }
            // The class checklist is the second, independent accounting of a
            // hunt's completeness, and it is the one that covers the classes
            // the task graph never plans. The task graph here plans ~13 classes
            // (recon/surface tooling plus a handful of exploit tasks); the
            // shipped checklist names 102 (all of WSTG). Without this gate a hunt reported
            // `surface_exhausted` — and the report said "nothing remains" —
            // while classes like `graphql`, `request-smuggling`,
            // `cache-poisoning`, `race-condition`, `nosniff`/header posture and
            // `sensitive-data-exposure` had never been reached. "The scanner
            // queue drained" is not "the class universe is covered".
            //
            // Only classes never reached block here. A class ruled out *with a
            // reason* (no XML surface in scope, out-of-scope per program rules)
            // is accounted for, not outstanding, so honouring a documented
            // exclusion never traps a hunt in `coverage_incomplete`. Classes
            // that were tried or confirmed do not block either.
            if self.unreached_checklist_classes().await > 0 {
                return StopReason::CoverageIncomplete;
            }
            return if dried_up_turns >= NO_SIGNAL_TURN_LIMIT {
                StopReason::NoNewSignal
            } else {
                StopReason::SurfaceExhausted
            };
        }

        if self.get_ready_tasks().await.is_empty() {
            return StopReason::Blocked;
        }
        // There is runnable surface: keep going while it exists.
        StopReason::Continue
    }

    /// The checklist as this run's recorded evidence actually leaves it.
    ///
    /// This is the single source of truth for "what classes has this run
    /// accounted for". Three consumers depend on it and they must not be able
    /// to disagree:
    ///
    /// * [`Self::unreached_checklist_classes`] — the stop decision;
    /// * [`Self::coverage_checklist_section`] — the report;
    /// * [`Self::plan_class_matrix_tasks`] — what work is still owed.
    ///
    /// A class counts as *reached* when an execution-coverage record names it,
    /// when a verified finding names it, or when the gap audit holds a cell
    /// whose state counts as coverage (a control-ledger verdict — real
    /// evidence that arrives through a different path than a scanner task).
    /// A class counts as *accounted for* when the run ruled it out with a
    /// reason, including a measurement that ran and was recorded `Invalid`
    /// with its blocker: that is a reportable gap, not silent untried work.
    pub async fn accounted_checklist(
        &self,
    ) -> crate::alphacode_security_core::coverage_checklist::CoverageChecklist {
        use crate::alphacode_security_core::coverage_checklist::CoverageChecklist;
        let mut checklist = CoverageChecklist::all();
        {
            let coverage = self.execution_coverage.read().await;
            for attempt in coverage.iter() {
                if let Some(class) = vuln_class_for_task(&attempt.task_id) {
                    checklist.mark_tried(&class);
                }
            }
        }
        {
            let findings = self.verified_findings.read().await;
            for finding in findings.values() {
                if let Some(class) = vuln_class_for_task(&finding.id) {
                    checklist.mark_confirmed(&class);
                }
            }
        }
        {
            let audit = self.gap_audit.read().await;
            for cell in audit.cells() {
                if cell.state.counts_as_coverage() {
                    checklist.mark_tried(&cell.class);
                } else if cell.state
                    == crate::alphacode_security_core::gap_audit::CellState::Invalid
                    && cell.blocker.is_some()
                {
                    checklist.rule_out(
                        &cell.class,
                        cell.blocker.as_deref().unwrap_or("measurement invalid"),
                    );
                }
            }
        }
        checklist
    }

    /// Classes on the shipped checklist that this run has neither reached nor
    /// explicitly ruled out.
    ///
    /// This is the coverage question the task graph cannot answer: it counts
    /// *classes*, not tasks, and it counts a documented exclusion as accounted
    /// for. See [`Self::accounted_checklist`] for the shared accounting.
    pub async fn unreached_checklist_classes(&self) -> usize {
        let checklist = self.accounted_checklist().await;
        checklist.not_tried().len()
    }

    /// A coverage dashboard for the operator.
    ///
    /// This is the single place "untested" is distinguished from "secure".
    /// The task graph bounds *execution*; it does not establish that every
    /// discovered surface was exercised. Surfaces that were never reached are
    /// reported as gaps, never as a clean result.
    ///
    /// Generate follow-up tasks from what the hunt has already found.
    ///
    /// Until now the task graph was fixed at `initialize()` time: a
    /// confirmed IDOR changed nothing about what ran next. This closes
    /// that loop with an explicit, auditable rule table — a finding whose
    /// id/detail names a class spawns the sibling-class probe that class
    /// implies (IDOR -> cross-actor authz retest as the *peer* actor,
    /// which also feeds per-actor coverage; XSS -> deep dalfox pass;
    /// SQLi -> sqlmap; SSRF -> nuclei SSRF templates). Rules are
    /// keyword-matched against the recorded id+detail, generated ids are
    /// deterministic, and existing ids are never duplicated, so calling
    /// this after every discovery wave is safe.
    pub async fn plan_followup_tasks(&self) -> Vec<BountyTask> {
        const RULES: &[(&[&str], &str, &str, &str)] = &[
            (
                &["idor", "bola", "broken access"],
                "authz_cross_actor",
                "httpx",
                "Cross-actor authorization retest (BFLA/tenant sibling of an object-level finding)",
            ),
            (
                &["xss", "cross-site scripting"],
                "xss_deep",
                "dalfox",
                "Deep XSS pass on the surface that produced a scripting finding",
            ),
            (
                &["sqli", "sql injection"],
                "sqli_deep",
                "sqlmap",
                "Deep SQL injection pass on the surface that produced an injection finding",
            ),
            (
                &["ssrf", "server-side request"],
                "ssrf_templates",
                "nuclei",
                "SSRF template sweep after a server-side request finding",
            ),
            // One confirmed clue widens the sweep to the sibling classes its
            // mechanism implies. Every rule names a supported scanner binary
            // and its generated task carries `derived_from` lineage, so the
            // escalation is auditable and the class it targets can be mapped
            // back to the checklist. Rules are additive: an existing follow-up
            // id is never duplicated, so this table can grow safely.
            (
                &[
                    "open redirect",
                    "open-redirect",
                    "redirect_uri",
                    "redirect url",
                ],
                "open_redirect_templates",
                "nuclei",
                "Redirect/OAuth-template sweep after a redirect finding (redirects chain into SSRF and token theft)",
            ),
            (
                &["crlf", "response splitting", "header injection"],
                "crlf_deep",
                "crlfuzz",
                "CRLF/response-splitting sweep on the surface that reflected a header",
            ),
            (
                &["cors", "cross-origin", "access-control-allow-origin"],
                "cors_deep",
                "corsy",
                "CORS misconfiguration sweep after an origin-reflection signal",
            ),
            (
                &["cache", "web cache", "cache-poison"],
                "cache_templates",
                "nuclei",
                "Cache-poisoning/deception template sweep after a cache signal",
            ),
            (
                &["traversal", "lfi", "file read", "path traversal"],
                "traversal_templates",
                "nuclei",
                "Traversal/LFI template sweep after a file-read finding",
            ),
            (
                &["takeover", "dangling", "cname", "nxdomain"],
                "takeover_templates",
                "nuclei",
                "Subdomain-takeover template sweep after a dangling-DNS finding",
            ),
            (
                &[
                    "default credential",
                    "default login",
                    "exposed admin",
                    "admin panel",
                    "login page",
                    "auth surface",
                ],
                "default_login",
                "nuclei",
                "Default-login/exposed-panel sweep after an authentication surface is discovered",
            ),
            (
                &["jwt", "bearer token", "id_token", "access_token"],
                "jwt_templates",
                "nuclei",
                "JWT template sweep after a token finding",
            ),
            (
                &["graphql", "introspection", "graphql endpoint"],
                "graphql_templates",
                "nuclei",
                "GraphQL template sweep after a GraphQL surface is found",
            ),
            (
                &["upload", "multipart", "file upload"],
                "upload_templates",
                "nuclei",
                "Upload-abuse template sweep after an upload finding",
            ),
            (
                &["backup", ".env", ".git", "source leak", "config file"],
                "artifact_bruteforce",
                "feroxbuster",
                "Backup/config/source artifact discovery on the surface that leaked a path",
            ),
            (
                &["secret", "api key", "apikey", "credential", "token leak"],
                "secret_harvest",
                "katana",
                "Re-crawl the surface for adjacent secret-bearing endpoints after a secret finding",
            ),
            (
                &["smuggling", "desync", "te.cl", "cl.te"],
                "smuggling_confirm",
                "nuclei",
                "Desync/smuggling template confirm after a framing anomaly",
            ),
            (
                &["kubernetes", "docker", "container", "orchestrator", "k8s"],
                "container_templates",
                "nuclei",
                "Exposed-container/orchestrator template sweep after a container signal",
            ),
        ];
        let vulns = self.vulnerabilities.read().await;
        // Follow-up sources: recorded findings, plus hypotheses the
        // lifecycle has promoted (supported, confirmed, verification
        // complete) whose class no finding covers yet — a promoted
        // hypothesis earns the same deep-pass follow-ups a finding
        // would, with its lineage pointing at the hypothesis.
        let promoted: Vec<(String, String)> = {
            let set = self.hypothesis_set.read().await;
            set.promotion_candidates()
                .iter()
                .map(|h| (format!("hypothesis_{}", h.id), h.description.clone()))
                .collect()
        };
        let mut sources: Vec<(String, String)> = vulns
            .iter()
            .map(|(id, detail)| (id.clone(), detail.clone()))
            .collect();
        for (id, detail) in promoted {
            let class = id.trim_start_matches("hypothesis_").to_lowercase();
            if !sources
                .iter()
                .any(|(existing, _)| existing.to_lowercase().contains(&class))
            {
                sources.push((id, detail));
            }
        }
        if sources.is_empty() {
            return Vec::new();
        }
        drop(vulns);
        let mut tasks = self.tasks.write().await;
        let mut created = Vec::new();
        for (vuln_id, detail) in sources.iter() {
            let haystack = format!("{vuln_id} {detail}").to_lowercase();
            for (keywords, rule_id, tool, rationale) in RULES {
                if !keywords.iter().any(|k| haystack.contains(k)) {
                    continue;
                }
                let slug: String = vuln_id
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                let id = format!("followup_{rule_id}_{slug}");
                if tasks.contains_key(&id) {
                    continue;
                }
                let dependency = tasks
                    .keys()
                    .find(|existing| {
                        existing.as_str() != id
                            && keywords.iter().any(|k| existing.to_lowercase().contains(k))
                    })
                    .cloned();
                // Structured lineage: every generated task names the
                // finding and rule that spawned it, so the exploration
                // graph can be walked backwards from any follow-up to
                // the evidence that justified it.
                let params = if *rule_id == "authz_cross_actor" {
                    serde_json::json!({
                        "url": [],
                        "auth_matrix": true,
                        "actor": "peer",
                        "derived_from": vuln_id,
                        "rule_id": rule_id,
                    })
                } else {
                    serde_json::json!({
                        "url": [],
                        "derived_from": vuln_id,
                        "rule_id": rule_id,
                    })
                };
                let task = BountyTask {
                    id: id.clone(),
                    name: format!("Follow-up: {rationale}"),
                    description: format!(
                        "Generated by plan_followup_tasks from finding '{vuln_id}': {rationale}."
                    ),
                    tool: tool.to_string(),
                    params,
                    phase: BountyPhase::Exploitation,
                    completed: false,
                    result: None,
                    dependencies: dependency.into_iter().collect(),
                    priority: 45,
                    estimated_duration: 120,
                    retry_count: 0,
                    max_retries: 1,
                };
                tasks.insert(id, task.clone());
                created.push(task);
            }
        }
        created
    }

    /// Plan one class-task per (in-scope asset × untried vulnerability class).
    ///
    /// The fixed `initialize` graph plans ~13 classes; the shipped checklist
    /// names 37 (+87 WSTG rows). `plan_followup_tasks` only reacts to findings
    /// it has already produced, so a hunt that finds nothing spawns nothing and
    /// closes with the majority of classes never attempted on any asset — the
    /// "surrendered fast" failure. This closes the loop the other way: for each
    /// discovered asset and each class the audit still shows as a gap, it emits
    /// a task, so coverage grows to the class × asset matrix instead of
    /// standing still.
    ///
    /// Bounded deliberately: at most [`MAX_CLASS_MATRIX_TASKS`] tasks are added
    /// per call, and at most [`MAX_CLASS_MATRIX_ASSETS_PER_CALL`] assets are
    /// considered — in sorted order, skipping assets whose untried classes are
    /// already fully planned, so repeated calls advance through the inventory.
    /// Task ids are deterministic (`matrix_<class>_<asset-hash>`), so a second
    /// call never duplicates a task that already exists.
    pub async fn plan_class_matrix_tasks(&self) -> Vec<BountyTask> {
        // Stop growing the work list once the ceiling is reached; see
        // `MAX_AGENT_WORKLIST_TASKS`.
        {
            let tasks = self.tasks.read().await;
            let outstanding = tasks
                .values()
                .filter(|task| !task.completed && is_agent_directed_task_tool(&task.tool))
                .count();
            if outstanding >= MAX_AGENT_WORKLIST_TASKS {
                return Vec::new();
            }
        }

        // Which classes are still untried? Reuse the same accounting the stop
        // decision and the report use, so the three can never disagree.
        let checklist = self.accounted_checklist().await;
        let untried: Vec<String> = checklist
            .not_tried()
            .iter()
            .map(|class| class.slug.clone())
            .collect();
        if untried.is_empty() {
            return Vec::new();
        }

        // In-scope assets: the target itself plus every discovered URL and
        // service locator, deduplicated. Sorted for determinism.
        let assets: Vec<String> = {
            let mut set = std::collections::BTreeSet::new();
            set.insert(self.target.clone());
            for url in self.urls.read().await.iter() {
                set.insert(url.clone());
            }
            for locator in self.services.read().await.keys() {
                set.insert(locator.clone());
            }
            set.into_iter().collect()
        };

        // Consider only assets that still have at least one untried class
        // without a task. Truncating the sorted inventory to the first N assets
        // would re-plan the same prefix on every call and leave the rest of the
        // inventory permanently unplanned; skipping completed assets makes each
        // call advance through the matrix instead.
        let assets: Vec<String> = {
            let planned = self.tasks.read().await;
            assets
                .into_iter()
                .filter(|asset| {
                    let suffix = asset_task_suffix(asset);
                    untried
                        .iter()
                        .any(|class| !planned.contains_key(&format!("matrix_{class}_{suffix}")))
                })
                .take(MAX_CLASS_MATRIX_ASSETS_PER_CALL)
                .collect()
        };
        if assets.is_empty() {
            return Vec::new();
        }

        let mut created = Vec::new();
        {
            let mut planned = self.tasks.write().await;
            'outer: for asset in &assets {
                for class in &untried {
                    if created.len() >= MAX_CLASS_MATRIX_TASKS {
                        break 'outer;
                    }
                    let id = format!("matrix_{class}_{}", asset_task_suffix(asset));
                    // Deterministic id: a class already planned for this asset
                    // is never duplicated, and coverage of it retires the cell.
                    if planned.contains_key(&id) {
                        continue;
                    }
                    // The class's minimum honest probe, from the same checklist
                    // the coverage gate reads, so the instruction and the
                    // accounting can never drift apart.
                    let probe = checklist
                        .classes()
                        .iter()
                        .find(|c| &c.slug == class)
                        .map(|c| c.probe.as_str())
                        .unwrap_or("Apply the coverage-checklist probe for this class.");
                    let task = BountyTask {
                        id: id.clone(),
                        name: format!("{class} on {asset}"),
                        // The probe *is* the technique: the checklist names the
                        // minimum honest test for the class, so the job carries
                        // the method, not just the class label. A breadth-first
                        // pass that only named classes would leave the agent to
                        // re-derive the technique for all 102 of them; the
                        // checklist has already done that work.
                        description: format!(
                            "Test the {class} class on {asset}.\n\nTechnique: {probe}\n\n\
                             Record tried/confirmed/ruled-out-with-reason so the class is \
                             accounted for on this asset."
                        ),
                        // Agent-directed, not a scanner: no binary exists for
                        // "test class X on asset Y", and pretending otherwise
                        // made every one of these tasks fail permanently while
                        // pinning `stop_decision` on unresolved pending work.
                        // See `AGENT_DIRECTED_TASK_TOOL`.
                        tool: AGENT_DIRECTED_TASK_TOOL.to_string(),
                        params: serde_json::json!({
                            "intent": format!("probe {class} on {asset}"),
                            "asset": asset,
                            "vuln_class": class,
                            "source": "class_matrix",
                        }),
                        phase: BountyPhase::VulnerabilityDiscovery,
                        completed: false,
                        result: None,
                        dependencies: Vec::new(),
                        priority: 40,
                        estimated_duration: 90,
                        retry_count: 0,
                        max_retries: 1,
                    };
                    planned.insert(id, task.clone());
                    created.push(task);
                }
            }
        }
        created
    }

    /// The agent-directed work list: every (asset × class) job the hunt still
    /// owes, ranked so the highest-value gap is first.
    ///
    /// This is the publish half of [`Self::plan_class_matrix_tasks`]. The
    /// planner creates the jobs; this is how the reasoning agent — the only
    /// component that can actually run them, because it owns httpflow/http
    /// sessions, negative controls and proof — learns what to hunt next
    /// without re-deriving the coverage matrix itself.
    ///
    /// Only work whose class is still `NotTried` in
    /// [`Self::accounted_checklist`] is listed: coverage recorded by a
    /// previous pass retires the class from the handoff the same way it
    /// retires it from the stop decision.
    ///
    /// Ranking is by the same class profile the gap audit uses for its cell
    /// metadata (`class_cell_profile`), so the work list, the gap list and the
    /// ranked hypothesis plan all point at the same highest-value class
    /// instead of disagreeing. Ties break on asset then class so two calls
    /// over the same state return the same order.
    pub async fn agent_worklist(&self, limit: usize) -> Vec<BountyTask> {
        // "Outstanding" is class accounting, not task bookkeeping: nothing in
        // the headless loop completes an agent-directed task, so without this
        // filter the list would keep naming classes a previous pass already
        // covered. The checklist is computed before the task lock is taken so
        // the two read locks are never nested.
        let checklist = self.accounted_checklist().await;
        let tasks = self.tasks.read().await;
        let mut work: Vec<BountyTask> = tasks
            .values()
            .filter(|task| {
                !task.completed
                    && is_agent_directed_task_tool(&task.tool)
                    && task
                        .params
                        .get("vuln_class")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|class| {
                            checklist.status(class)
                                == Some(
                                    crate::alphacode_security_core::coverage_checklist::ClassStatus::NotTried,
                                )
                        })
            })
            .cloned()
            .collect();
        work.sort_by(|a, b| {
            let impact = |task: &BountyTask| {
                let class = task
                    .params
                    .get("vuln_class")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                crate::alphacode_security_core::gap_audit::class_cell_profile(class)
                    .0
                    .base()
            };
            // Higher class ceiling first: the gap list's own ranking.
            impact(b)
                .partial_cmp(&impact(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        work.truncate(limit);
        work
    }

    /// Record one wave of outcomes into the per-tool learning stats.
    ///
    /// An outcome is *useful evidence* when the task's coverage audit shows
    /// at least one successful, non-partial call; for executors that do not
    /// record coverage, a non-empty successful result counts instead. Cost
    /// is the task's estimated duration, so the stats reflect effort spent.
    pub async fn record_task_outcomes(&self, results: &[(String, Result<String>)]) {
        if results.is_empty() {
            return;
        }
        let tasks = self.tasks.read().await;
        let coverage = self.execution_coverage.read().await;
        let mut outcomes = self.tool_outcomes.write().await;
        let mut hypothesis_updates: Vec<(String, bool, String)> = Vec::new();
        let mut cycle_feed: Vec<(String, String, bool, bool, f32, String)> = Vec::new();
        for (id, result) in results {
            let Some(task) = tasks.get(id) else { continue };
            let audited = coverage.iter().rev().find(|a| &a.task_id == id);
            let useful_evidence = match audited {
                Some(audit) => audit.successful_calls > 0 && !audit.is_partial(),
                None => result.as_ref().is_ok_and(|out| !out.trim().is_empty()),
            };
            outcomes.entry(task.tool.clone()).or_default().record(
                result.is_ok(),
                useful_evidence,
                task.estimated_duration,
                if useful_evidence { 1.0 } else { 0.1 },
            );
            // The adaptive cycle eats the same outcome: one observation
            // (tool output truncated to 512 chars — the cycle hashes
            // content, so unbounded output would bloat its evidence
            // graph) plus the per-task outcome record, with the same
            // useful-evidence/info-gain convention as the learning
            // stats. Collected here and fed after the guards drop so
            // the cycle lock never nests inside the task/coverage
            // locks.
            let outcome_text: String = match result {
                Ok(out) => out.chars().take(512).collect(),
                Err(err) => format!("{err}").chars().take(512).collect(),
            };
            cycle_feed.push((
                id.clone(),
                task.tool.clone(),
                result.is_ok(),
                useful_evidence,
                if useful_evidence { 1.0 } else { 0.1 },
                outcome_text,
            ));
            if let Some(class) = vuln_class_for_task(id) {
                hypothesis_updates.push((class, useful_evidence, task.tool.clone()));
            }
        }
        drop(outcomes);
        drop(coverage);
        drop(tasks);
        if !cycle_feed.is_empty() {
            let mut cycle = self.cycle.write().await;
            for (id, tool, success, useful_evidence, info_gain, text) in cycle_feed {
                cycle.observe(tool, text.clone(), None);
                cycle.record_outcome(id, success, useful_evidence, info_gain, text);
            }
        }
        // Feed the same outcomes into the hypothesis lifecycle: useful
        // evidence supports the class hypothesis; an outcome without it
        // is a recorded negative on the tool's dimension, so repeated
        // empty passes accumulate toward the hypothesis's own kill and
        // insufficiency rules instead of evaporating with the wave.
        if !hypothesis_updates.is_empty() {
            let mut set = self.hypothesis_set.write().await;
            for (class, useful_evidence, tool) in hypothesis_updates {
                let Some(hypothesis) = set.get_mut(&class) else {
                    continue;
                };
                if useful_evidence {
                    hypothesis.add_evidence(HypothesisEvidence {
                        id: format!("{class}-evidence-{}", hypothesis.evidence.len()),
                        description: format!("Task outcome produced useful evidence via {tool}"),
                        evidence_type: EvidenceType::ToolOutput,
                        data: String::new(),
                        supports_hypothesis: Some(true),
                        collected_by: Some(tool),
                        timestamp: chrono::Utc::now().to_rfc3339(),
                    });
                } else {
                    let _ =
                        hypothesis.record_negative("task completed without useful evidence", &tool);
                }
            }
        }
    }

    /// Recompute pending task priorities from per-tool outcome history.
    ///
    /// The adjustment is deliberately small and bounded (at most 2 bands)
    /// so the hand-set phase order stays recognisable: a tool that keeps
    /// producing evidence pulls its pending tasks earlier; a tool whose
    /// calls mostly fail pushes its tasks later instead of burning the
    /// same budget every wave. Tasks need at least two recorded outcomes
    /// for their tool before they move — one lucky or unlucky run is not
    /// a trend. Recomputed from `base_priorities` every call, so waves
    /// cannot compound the adjustment.
    pub async fn adapt_pending_priorities(&self) {
        let outcomes = self.tool_outcomes.read().await;
        if outcomes.is_empty() {
            return;
        }
        let mut bases = self.base_priorities.write().await;
        let mut tasks = self.tasks.write().await;
        for task in tasks.values_mut() {
            let base = *bases.entry(task.id.clone()).or_insert(task.priority);
            if task.completed {
                continue;
            }
            let Some(stats) = outcomes.get(&task.tool) else {
                continue;
            };
            if stats.executions < 2 {
                continue;
            }
            let adjustment: i64 = if stats.evidence_rate() >= 0.5 {
                -2
            } else if stats.success_rate() < 0.34 {
                2
            } else if stats.success_rate() >= 0.75 {
                -1
            } else {
                0
            };
            task.priority = (i64::from(base) + adjustment).clamp(0, i64::from(base) + 4) as u32;
        }
    }

    /// Snapshot of per-tool outcome stats (for reports and tests).
    pub async fn tool_outcomes_snapshot(
        &self,
    ) -> HashMap<String, crate::alphacode_security_core::ActionOutcomeStats> {
        self.tool_outcomes.read().await.clone()
    }

    /// Snapshot of the adaptive cycle's live state: evidence ingested,
    /// trajectory steps recorded and the last action the cycle recorded
    /// an outcome for. The cycle is fed by `record_task_outcomes`
    /// every wave; this is how its ranking and stopping judgement
    /// become observable instead of running on an empty history.
    pub async fn cycle_snapshot(&self) -> crate::alphacode_security_core::AdaptiveSnapshot {
        self.cycle.read().await.snapshot()
    }

    /// The universe of vuln classes is the *planned task graph*, not the set of
    /// attempts that happened to run. Deriving it from `execution_coverage` made
    /// `untested_classes` vacuous by construction: a task that never ran has no
    /// attempt, so it never entered the universe, so it could never be reported
    /// as untested. A phase whose tools were all missing therefore produced a
    /// dashboard reading "nothing untested" — the exact silent-clean-target
    /// result the module docstring promises to prevent. `tasks` is the right
    /// source because it is populated by `initialize()` (or restored on resume)
    /// and contains work that was planned and never executed.
    pub async fn coverage_dashboard(&self) -> CoverageDashboard {
        let (subdomains, urls, tasks, services) = tokio::join!(
            self.subdomains.read(),
            self.urls.read(),
            self.tasks.read(),
            self.services.read(),
        );
        let attempts = self.execution_coverage.read().await;

        let mut tracker = CoverageTracker::new();
        tracker.set_discovered_endpoints(subdomains.len() + urls.len());

        // One record per (call, endpoint) the attempt actually made. This
        // loop used to emit a single record per attempt with the hunt
        // target as the "endpoint", the tool name as the "method", and
        // the task id as the "vuln class" — bookkeeping wearing the
        // clothes of coverage, so per-endpoint and per-class questions
        // were unanswerable. Attempts now carry their hydrated endpoints
        // (`input_endpoints`), the class is mapped from the task, the
        // timestamp is the attempt's real finish time, and confidence is
        // per call: a failed call proves nothing (0.0), a call inside a
        // partial attempt is weaker than a clean full pass.
        for attempt in attempts.iter() {
            let vuln_class =
                vuln_class_for_task(&attempt.task_id).unwrap_or_else(|| attempt.task_id.clone());
            let skill_used = tasks
                .get(&attempt.task_id)
                .and_then(|t| t.params.get("skill"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let notes = attempt.is_partial().then(|| {
                format!(
                    "stop_reason={}; deferred={}; failed={}",
                    attempt.stop_reason,
                    attempt.deferred_input_indices.len(),
                    attempt.failed_input_indices.len()
                )
            });
            // Legacy attempts (recorded before endpoints were journaled)
            // still produce one record against the aggregate target.
            let calls: Vec<Vec<String>> = if attempt.input_endpoints.is_empty() {
                vec![vec![attempt.target.clone()]]
            } else {
                attempt.input_endpoints.clone()
            };
            for (call_idx, endpoints) in calls.iter().enumerate() {
                if call_idx >= attempt.inputs_attempted {
                    break;
                }
                let failed = attempt.failed_input_indices.contains(&call_idx)
                    || attempt.in_flight_input_index == Some(call_idx);
                let result = if failed {
                    coverage::TestResult::Error
                } else {
                    coverage::TestResult::NoVulnerability
                };
                let confidence = if failed {
                    0.0
                } else if attempt.is_partial() {
                    0.4
                } else {
                    0.8
                };
                for endpoint in endpoints {
                    let method =
                        if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
                            if attempt.tool == "sqlmap" {
                                "GET/POST"
                            } else {
                                "GET"
                            }
                        } else {
                            "n/a"
                        };
                    tracker.record_test(coverage::TestRecord {
                        endpoint: endpoint.clone(),
                        method: method.to_string(),
                        vuln_class: vuln_class.clone(),
                        result: result.clone(),
                        confidence,
                        agent: None,
                        actor: attempt.actor.clone(),
                        skill_used: skill_used.clone(),
                        timestamp: attempt.finished_at.clone().unwrap_or_default(),
                        notes: notes.clone(),
                    });
                }
            }
        }

        // Technology coverage: for each discovered service, the classes
        // actually attempted against hosts running it (matched by the
        // attempt's target containing the service's host). TechCoverage
        // had no writer before this; it is derived only from attempts
        // that really ran, never from the plan alone.
        {
            let planned: Vec<String> = tasks
                .values()
                .filter_map(|t| vuln_class_for_task(&t.id))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            for (host, service) in services.iter() {
                for attempt in attempts.iter() {
                    if attempt.target.contains(host.as_str()) {
                        let class = vuln_class_for_task(&attempt.task_id)
                            .unwrap_or_else(|| attempt.task_id.clone());
                        tracker.record_tech_attempt(service, &class, &planned);
                    }
                }
            }
        }

        // The planned universe is the set of vulnerability *classes* the
        // task graph tests, mapped from task ids — not the raw task ids
        // themselves, which made "untested classes" a list of bookkeeping
        // names. `BTreeSet` keeps the dashboard deterministic so two runs
        // over the same task graph report gaps in the same order.
        let all_classes: Vec<String> = tasks
            .values()
            .filter_map(|t| vuln_class_for_task(&t.id))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        CoverageDashboard::from_tracker(&tracker, &all_classes)
    }

    /// Get all tasks that are ready to execute (all dependencies completed).
    pub async fn get_ready_tasks(&self) -> Vec<BountyTask> {
        let (terminal, skipped) = self.dep_context().await;
        let tasks = self.tasks.read().await;
        let mut ready: Vec<_> = tasks
            .values()
            .filter(|t| {
                !t.completed
                    // An agent-directed task is published to the reasoning
                    // agent by `agent_worklist`, not dispatched as a probe.
                    && !is_agent_directed_task_tool(&t.tool)
                    && t.dependencies
                        .iter()
                        .all(|dep| Self::dep_is_satisfied(&tasks, &terminal, &skipped, dep))
            })
            .cloned()
            .collect();
        // Priority (the hand-set phase order) stays primary. Within a
        // band, shortest estimated duration first: more tasks complete
        // per wave, so state-producing results land sooner for the tasks
        // that depend on them, and a long task cannot head-of-line block
        // a band of quick wins. Id is the final deterministic tiebreak.
        ready.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.estimated_duration.cmp(&b.estimated_duration))
                .then_with(|| a.id.cmp(&b.id))
        });
        ready
    }

    /// Execute all ready tasks in parallel, respecting dependencies.
    ///
    /// This is the core performance improvement: independent tasks run
    /// concurrently instead of sequentially. Tasks with dependencies wait
    /// for their prerequisites to complete.
    pub async fn execute_ready_tasks<F, Fut>(&self, executor: F) -> Vec<(String, Result<String>)>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        use futures::stream::{self, StreamExt};

        let ready = self.get_ready_tasks().await;
        if ready.is_empty() {
            return Vec::new();
        }

        let results: Vec<(String, Result<String>)> = stream::iter(ready)
            .map(|task| {
                let executor = &executor;
                async move {
                    // Panic boundary per task (see dispatch_window).
                    let result = match crate::alphacode_core::panic_util::catch_unwind_suppressed(
                        executor(&task),
                    )
                    .await
                    {
                        Ok(result) => result,
                        Err(payload) => Err(anyhow::anyhow!(
                            "task {} panicked and was isolated: {}",
                            task.id,
                            crate::alphacode_core::panic_util::panic_payload_to_string(
                                payload.as_ref()
                            )
                        )),
                    };
                    (task.id.clone(), result)
                }
            })
            .buffer_unordered(8) // Max 8 concurrent tasks
            .collect()
            .await;

        // Mark completed tasks. A failure here used to be swallowed
        // entirely (`let _ =` on an unwrap-guarded call); log it, since a
        // task that ran but never records completion will be re-run.
        for (id, result) in &results {
            if let Ok(output) = result
                && let Err(error) = self.complete_task(id, output.clone()).await
            {
                crate::alphacode_logging::warn(&format!(
                    "Failed to mark task {id} complete: {error}"
                ));
            }
        }

        // Feedback loop: what this wave produced reorders what is left.
        self.record_task_outcomes(&results).await;
        self.adapt_pending_priorities().await;

        results
    }

    /// Execute all tasks for a phase in parallel, honouring declared
    /// dependencies.
    ///
    /// Tasks are run in dependency *waves*: everything whose prerequisites are
    /// already complete runs concurrently, then the wave is committed and the
    /// next one is computed. This used to run every task in the phase at once
    /// regardless of `dependencies`, so e.g. `surface_katana` and
    /// `surface_feroxbuster` — both declared as depending on `surface_httpx` —
    /// were launched before their prerequisite had produced any output.
    ///
    /// A task whose dependency failed can never become ready, so if a wave
    /// completes nothing new the remainder is reported as blocked rather than
    /// spun on.
    pub async fn execute_phase_tasks<F, Fut>(
        &self,
        phase: BountyPhase,
        executor: F,
    ) -> Vec<(String, Result<String>)>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        use futures::stream::{self, StreamExt};

        let mut all_results: Vec<(String, Result<String>)> = Vec::new();
        // `get_tasks_for_phase` returns completed tasks too, which would make
        // every wave empty on a resumed run and report already-finished work
        // as blocked. Seed only what is still outstanding.
        // Seed this phase's order from the effort plan before the first
        // wave is selected: hypothesis evidence, not only the hand-set
        // template priorities, decides what runs first.
        self.replan_from_gaps().await;
        let mut remaining: Vec<String> = self
            .get_tasks_for_phase(phase)
            .await
            .into_iter()
            .filter(|t| !t.completed)
            .map(|t| t.id)
            .collect();

        // Per-task retry cooldowns: a failed scanner task re-enters
        // the wave only after its backoff (see `retry_backoff`),
        // while independent ready tasks keep running — backoff must
        // not stall the phase, and instant requeue must not amplify
        // the failure that just refused the task.
        let mut cooldown_until: HashMap<String, tokio::time::Instant> = HashMap::new();
        while !remaining.is_empty() {
            let dep_ready_ids = self.ready_subset(&remaining).await;
            let now = tokio::time::Instant::now();
            let ready_ids: Vec<String> = dep_ready_ids
                .iter()
                .filter(|id| cooldown_until.get(*id).is_none_or(|until| *until <= now))
                .cloned()
                .collect();
            if ready_ids.is_empty() && !dep_ready_ids.is_empty() {
                // Everything dependency-ready is cooling down: wait
                // for the earliest cooldown instead of declaring the
                // remainder blocked.
                if let Some(wait) = dep_ready_ids
                    .iter()
                    .filter_map(|id| cooldown_until.get(id))
                    .min()
                    .map(|until| until.saturating_duration_since(now))
                    .filter(|wait| !wait.is_zero())
                {
                    tokio::time::sleep(wait).await;
                }
                continue;
            }
            if ready_ids.is_empty() {
                // Nothing in this phase can proceed; every remaining task is
                // waiting on a prerequisite that will never complete.
                crate::alphacode_logging::warn(&format!(
                    "Phase {:?}: {} tasks blocked by unmet dependencies: {:?}",
                    phase,
                    remaining.len(),
                    remaining
                ));
                for id in remaining {
                    let err = anyhow::Error::new(BountyError::prerequisite_not_met(
                        id.clone(),
                        "blocked by unmet task dependencies",
                    ));
                    all_results.push((id, Err(err)));
                }
                break;
            }

            let tasks: Vec<BountyTask> = {
                let all = self.tasks.read().await;
                ready_ids
                    .iter()
                    .filter_map(|id| all.get(id).cloned())
                    .collect()
            };

            let wave: Vec<(String, Result<String>)> = stream::iter(tasks)
                .map(|task| {
                    let executor = &executor;
                    async move {
                        let resource = (!task.replay_safe()).then_some(self.target.as_str());
                        let result = match self.task_pool.acquire(resource).await {
                            // Panic boundary per task (see dispatch_window).
                            Ok(_permit) => {
                                match crate::alphacode_core::panic_util::catch_unwind_suppressed(
                                    executor(&task),
                                )
                                .await
                                {
                                    Ok(result) => result,
                                    Err(payload) => Err(anyhow::anyhow!(
                                        "task {} panicked and was isolated: {}",
                                        task.id,
                                        crate::alphacode_core::panic_util::panic_payload_to_string(
                                            payload.as_ref()
                                        )
                                    )),
                                }
                            }
                            Err(error) => Err(anyhow::Error::new(BountyError::internal(
                                "probe pool acquire",
                                error,
                            ))),
                        };
                        (task.id.clone(), result)
                    }
                })
                .buffer_unordered(6) // Max 6 concurrent tasks per wave
                .collect()
                .await;

            // Record every successful execution. Two honesty rules live
            // here: a result carrying the partial-coverage marker is
            // ingested but NOT completed (see `record_partial_task`), and
            // a recording failure replaces the wave's Ok with an Err
            // instead of being discarded with `let _ =` while the wave
            // reports success for work that was never registered.
            let mut wave = wave;
            for (id, result) in &mut wave {
                let Ok(text) = result else { continue };
                let text = text.clone();
                let recording = if text.contains(PARTIAL_COVERAGE_MARKER) {
                    self.record_partial_task(id, text).await
                } else {
                    self.complete_task(id, text).await
                };
                if let Err(err) = recording {
                    *result = Err(anyhow::Error::new(BountyError::state_persistence(
                        "record",
                        format!("task result could not be recorded: {err}"),
                        None,
                    )));
                }
            }

            // A failed task is not a finished one.
            //
            // This used to retain nothing: every id in the wave was removed
            // from `remaining` regardless of outcome, so a task that failed
            // transiently (a tool that timed out, a scanner that raced its own
            // prerequisite) was dropped after a single attempt. The declared
            // `max_retries` on every task was dead config — nothing ever
            // incremented `retry_count` — and the phase then reported success
            // for work that never produced output. Retry only errors that a
            // second attempt can actually clear.
            // Feedback loop, per wave: outcomes recorded, pending
            // priorities recomputed before the next wave is selected.
            self.record_task_outcomes(&wave).await;
            self.adapt_pending_priorities().await;
            // The wave's evidence also feeds the effort plan: new gaps
            // and closed cells re-rank what the next wave should chase.
            self.replan_from_gaps().await;
            let retry_delays = self.note_failed_attempts(&wave).await;
            for (id, delay) in &retry_delays {
                cooldown_until.insert(id.clone(), tokio::time::Instant::now() + *delay);
            }
            // A task stays queued only while an attempt remains; everything
            // else is finished (succeeded, or out of retries).
            let finished: Vec<&String> = wave.iter().map(|(id, _)| id).collect();
            remaining.retain(|id| !finished.contains(&id) || retry_delays.contains_key(id));
            cooldown_until.retain(|id, _| remaining.contains(id));
            all_results.extend(wave);
        }

        // Findings change the graph itself: sibling-class follow-ups are
        // planned before the phase is reported complete. This used to run
        // only after VulnerabilityDiscovery, so a scanner signal produced
        // during Exploitation never spawned its deep-pass sibling.
        // Follow-ups are Exploitation-phase tasks and deduplicate by id,
        // so calling this after every phase is cheap; follow-ups created
        // by the Exploitation phase itself run on resume.
        self.plan_followup_tasks().await;

        // Only the final attempt per task is reported: an earlier `Err`
        // from an attempt that was retried and later succeeded must not
        // survive alongside the success (see `final_results_by_task`).
        final_results_by_task(all_results)
    }

    /// Record one failed attempt per retryable task and return the
    /// ids that still have an attempt left, each with its backoff
    /// delay before it may re-enter a wave.
    ///
    /// `max_retries` was declared on every task but never consumed, so the
    /// graph promised retries the engine never performed. Only failures a
    /// second attempt can plausibly clear are retried, under an
    /// error-class budget ([`ScannerRetryClass::retry_budget`]:
    /// rate-limit and timeout failures retry once, everything is
    /// bounded by [`MAX_TASK_RETRIES`]) and after exponential
    /// backoff with jitter ([`retry_backoff`]) — instant requeue of
    /// a full scanner task amplified exactly the rate-limit and
    /// timeout failures it was retrying. The class decision is
    /// typed first; only an error with no typed payload falls back
    /// to string markers (see [`scanner_retry_class`]).
    async fn note_failed_attempts(
        &self,
        wave: &[(String, Result<String>)],
    ) -> HashMap<String, std::time::Duration> {
        let mut retry_delays = HashMap::new();
        let mut terminal: Vec<(String, String)> = Vec::new();
        let mut tasks = self.tasks.write().await;
        for (id, result) in wave {
            let Err(err) = result else { continue };
            let class = scanner_retry_class(err);
            let mut will_retry = false;
            if let Some(class) = class
                && let Some(task) = tasks.get_mut(id)
                && task.replay_safe()
                && task.retry_count < class.retry_budget(task.max_retries)
            {
                task.retry_count += 1;
                let delay = retry_backoff(class, task.retry_count, id);
                crate::alphacode_logging::warn(&format!(
                    "Task {} failed ({:?}, attempt {}/{}); retrying in {:?}: {err}",
                    id,
                    class,
                    task.retry_count,
                    class.retry_budget(task.max_retries),
                    delay,
                ));
                retry_delays.insert(id.clone(), delay);
                will_retry = true;
            }
            if !will_retry {
                // No further attempt will be made this run: permanent
                // error, a non-replay-safe tool, or the retry budget is
                // spent. Record the failure as terminal so dependents are
                // released instead of starving behind it (the v1.1.36
                // loopback run: five failed recon tasks silently blocked
                // all fifteen downstream tasks for the whole run).
                terminal.push((id.clone(), err.to_string()));
            }
        }
        drop(tasks);
        if !terminal.is_empty() {
            let mut failures = self.terminal_task_failures.write().await;
            for (id, reason) in terminal {
                failures.entry(id).or_insert(reason);
            }
        }
        retry_delays
    }

    /// Whether a dependency currently releases its dependents: the
    /// dependency completed, it failed terminally (dependents proceed
    /// with seed-built inputs), or it was skipped at plan time because
    /// the target's shape made it meaningless.
    fn dep_is_satisfied(
        tasks: &HashMap<String, BountyTask>,
        terminal: &HashSet<String>,
        skipped: &HashSet<String>,
        dep: &str,
    ) -> bool {
        match tasks.get(dep) {
            Some(task) => task.completed || terminal.contains(dep),
            None => skipped.contains(dep),
        }
    }

    /// Snapshot the (terminal failures, skipped steps) id sets the
    /// dependency checks consult.
    async fn dep_context(&self) -> (HashSet<String>, HashSet<String>) {
        let terminal = self
            .terminal_task_failures
            .read()
            .await
            .keys()
            .cloned()
            .collect();
        let skipped = self
            .skipped_plan_steps
            .read()
            .await
            .iter()
            .map(|step| step.task_id.clone())
            .collect();
        (terminal, skipped)
    }

    /// Subset of `candidate_ids` whose dependencies are all complete.
    async fn ready_subset(&self, candidate_ids: &[String]) -> Vec<String> {
        let (terminal, skipped) = self.dep_context().await;
        let tasks = self.tasks.read().await;
        candidate_ids
            .iter()
            .filter(|id| {
                tasks.get(*id).is_some_and(|task| {
                    !task.completed
                        && task
                            .dependencies
                            .iter()
                            .all(|dep| Self::dep_is_satisfied(&tasks, &terminal, &skipped, dep))
                })
            })
            .cloned()
            .collect()
    }

    /// Run evidence-ranked questions across the dependency graph. Phases remain
    /// display metadata and do not delay a promising ready hypothesis.
    pub async fn run_parallel_workflow<F, Fut>(&self, executor: F) -> Result<()>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        let results = self.execute_hypothesis_tasks(executor).await;
        let failed = results.iter().filter(|(_, result)| result.is_err()).count();
        if failed != 0 {
            return Err(anyhow::Error::new(BountyError::internal(
                "hypothesis workflow",
                format!("{failed} hypotheses could not be tested; retained in experiment history"),
            )));
        }
        *self.current_phase.write().await = BountyPhase::Complete;
        Ok(())
    }
}

/// Summary of the orchestrator state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchestratorSummary {
    /// The target domain or URL
    pub target: String,
    /// Current phase
    pub current_phase: BountyPhase,
    /// Total number of tasks
    pub total_tasks: usize,
    /// Number of completed tasks
    pub completed_tasks: usize,
    /// Number of pending tasks
    pub pending_tasks: usize,
    /// Number of subdomains found
    pub subdomains_found: usize,
    /// Number of URLs found
    pub urls_found: usize,
    /// Number of unverified candidates harvested from scanner output
    pub vulnerabilities_found: usize,
    /// Number of findings whose structured proof verified against observed
    /// exchanges. This is the number that may be reported.
    pub verified_findings_found: usize,
    /// Number of HTTP exchanges actually observed.
    pub exchanges_observed: usize,
    /// Number of ports found
    pub ports_found: usize,
    /// Number of services found
    pub services_found: usize,
    #[serde(default)]
    pub partial_task_attempts: usize,
    #[serde(default)]
    pub deferred_tool_calls: usize,
}

impl std::fmt::Display for OrchestratorSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Bug Bounty Orchestrator Summary")?;
        writeln!(f, "===============================")?;
        writeln!(f, "Target: {}", self.target)?;
        writeln!(f, "Phase: {:?}", self.current_phase)?;
        writeln!(
            f,
            "Tasks: {}/{} completed",
            self.completed_tasks, self.total_tasks
        )?;
        writeln!(f, "Subdomains: {}", self.subdomains_found)?;
        writeln!(f, "URLs: {}", self.urls_found)?;
        writeln!(f, "Candidates (unverified): {}", self.vulnerabilities_found)?;
        writeln!(f, "Verified findings: {}", self.verified_findings_found)?;
        writeln!(f, "Exchanges observed: {}", self.exchanges_observed)?;
        writeln!(f, "Ports: {}", self.ports_found)?;
        writeln!(f, "Services: {}", self.services_found)?;
        writeln!(
            f,
            "Partial task attempts: {} · Deferred hydrated calls: {}",
            self.partial_task_attempts, self.deferred_tool_calls
        )?;
        writeln!(f, "Task completion is not exhaustive assessment coverage.")?;
        Ok(())
    }
}

/// The single-hop fallback table: the tool to try when `tool` itself is not
/// installed. Kept separate from [`resolve_tool_with_availability`] so the
/// chain-walking logic and the table can be tested independently.
fn fallback_alternative(tool: &str) -> Option<&'static str> {
    Some(match tool {
        // ProjectDiscovery toolkit alternates
        "gau" => "waybackurls",
        "waybackurls" => "gau",
        "katana" => "gau", // fall back to URL collector
        "subfinder" => "assetfinder",
        "amass" => "subfinder",
        "assetfinder" => "subfinder",
        "dnsx" => "subfinder",
        "httpx" => "curl",
        "nuclei" => "httpx",
        // Active probing tools
        "dalfox" => "gf", // fallback to pattern matching
        "corsy" => "gf",
        "crlfuzz" => "gf",
        "hakrawler" => "gospider",
        "ffuf" => "gobuster",
        // Additional tool alternatives
        "feroxbuster" => "gobuster",
        "gobuster" => "feroxbuster",
        "nikto" => "nuclei",     // template scanner as fallback
        "sqlmap" => "nuclei",    // template scanner as fallback
        "naabu" => "nmap",       // port scanner fallback
        "kxss" => "gf",          // XSS pattern matching fallback
        "meg" => "httpx",        // HTTP probe fallback
        "anew" => "sort",        // deduplication fallback
        "qsreplace" => "gf",     // query param manipulation fallback
        "unfurl" => "gf",        // URL analysis fallback
        "cariddi" => "katana",   // crawler fallback
        "puredns" => "dnsx",     // DNS resolver fallback
        "shuffledns" => "dnsx",  // DNS resolver fallback
        "alterx" => "subfinder", // subdomain permutation fallback
        _ => return None,
    })
}

/// Walk the fallback chain from `tool` until `is_present` finds an installed
/// binary, following multi-hop paths (e.g. `katana` -> `gau` ->
/// `waybackurls`). The previous single-hop lookup gave up whenever the first
/// alternative was missing too, returning a tool that did not exist. The
/// visited set makes cycles in the table (`gau` <-> `waybackurls`) terminate.
/// Returns the original `tool` when the entire chain is missing.
fn resolve_tool_with_availability(tool: &str, mut is_present: impl FnMut(&str) -> bool) -> String {
    if is_present(tool) {
        return tool.to_string();
    }
    let mut visited: HashSet<&str> = [tool].into_iter().collect();
    let mut current = tool;
    while let Some(alternative) = fallback_alternative(current) {
        // Reaching an already-probed name means every tool on the loop is
        // missing; stop instead of probing forever.
        if !visited.insert(alternative) {
            break;
        }
        if is_present(alternative) {
            return alternative.to_string();
        }
        current = alternative;
    }
    tool.to_string()
}

/// Whether a task tool runs inside the process — a bridge or internal
/// tool — and therefore never depends on an installed binary. These
/// are never availability-bound: planning them cannot fail with
/// "tool not found".
fn is_internal_task_tool(tool: &str) -> bool {
    matches!(tool, "noop" | "httpflow")
}

/// The fallback chain for `tool` in probe order, starting with `tool`
/// itself — the same walk `resolve_tool_with_availability` performs.
fn tool_fallback_chain(tool: &str) -> Vec<String> {
    let mut chain = vec![tool.to_string()];
    let mut visited: HashSet<&str> = [tool].into_iter().collect();
    let mut current = tool;
    while let Some(alternative) = fallback_alternative(current) {
        if !visited.insert(alternative) {
            break;
        }
        chain.push(alternative.to_string());
        current = alternative;
    }
    chain
}

/// Plan-time tool-availability binding: the skip step for one task
/// whose tool — and every fallback in its chain — is missing, or
/// `None` when the task can run.
///
/// This is the binding the CLI preflight previously lacked: preflight
/// *warned* about missing tools, but the plan still contained their
/// tasks, which then failed one at a time at runtime as typed
/// `tool_not_found` errors. Binding at plan time moves those tasks
/// into the skipped set (releasing their dependents, exactly like a
/// profile skip), names the install command, and points at the
/// built-in fallback so the surface is covered by an agent hunt
/// instead of silently dropped.
fn unavailable_tool_skip(
    task: &BountyTask,
    mut is_present: impl FnMut(&str) -> bool,
) -> Option<SkippedPlanStep> {
    if task.completed || is_internal_task_tool(&task.tool) {
        return None;
    }
    let chain = tool_fallback_chain(&task.tool);
    if chain.iter().any(|name| is_present(name)) {
        return None;
    }
    let install = crate::alphacode_app_core::bugbounty_doctor::TOOL_SPECS
        .iter()
        .find(|spec| spec.binary == task.tool)
        .map(|spec| spec.install)
        .unwrap_or("see `alphacode bug-bounty doctor` for install guidance");
    Some(SkippedPlanStep {
        task_id: task.id.clone(),
        tool: task.tool.clone(),
        reason: format!(
            "tool '{}' is not installed and no fallback in its chain ({}) is \
             available — skipped at plan time instead of failing as \
             'tool not found' mid-run. Install: {install}. Until then, \
             cover this surface with the built-in tools (httpflow / http) \
             in an agent hunt.",
            task.tool,
            chain.join(" → ")
        ),
    })
}

/// The availability skips for a whole plan, in task-id order so the
/// recorded skip list is deterministic.
fn tool_availability_skips(
    tasks: &HashMap<String, BountyTask>,
    is_present: impl FnMut(&str) -> bool,
) -> Vec<SkippedPlanStep> {
    let mut is_present = is_present;
    let mut ids: Vec<&String> = tasks.keys().collect();
    ids.sort();
    ids.iter()
        .filter_map(|id| unavailable_tool_skip(&tasks[*id], &mut is_present))
        .collect()
}

/// Probe closure over the doctor's `which`, shared by the plan-time
/// binding call sites.
fn doctor_is_present(name: &str) -> bool {
    use crate::alphacode_app_core::bugbounty_doctor::ToolStatus;
    matches!(
        crate::alphacode_app_core::bugbounty_doctor::which(name),
        ToolStatus::Present { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_chain_follows_multiple_hops() {
        // katana -> gau -> waybackurls: with katana and gau both missing, the
        // walk must reach waybackurls instead of giving up after one hop.
        let resolved = resolve_tool_with_availability("katana", |name| name == "waybackurls");
        assert_eq!(resolved, "waybackurls");
    }

    #[test]
    fn fallback_chain_cycles_terminate() {
        // gau <-> waybackurls form a cycle; with both missing the walk must
        // stop and return the original tool instead of looping forever.
        let resolved = resolve_tool_with_availability("gau", |_| false);
        assert_eq!(resolved, "gau");
    }

    #[test]
    fn fallback_prefers_the_requested_tool_when_present() {
        let resolved = resolve_tool_with_availability("nuclei", |_| true);
        assert_eq!(resolved, "nuclei");
    }

    fn binding_task(id: &str, tool: &str) -> BountyTask {
        BountyTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            tool: tool.to_string(),
            params: serde_json::json!({}),
            phase: BountyPhase::Reconnaissance,
            completed: false,
            result: None,
            dependencies: Vec::new(),
            priority: 1,
            estimated_duration: 10,
            retry_count: 0,
            max_retries: 0,
        }
    }

    #[test]
    fn availability_binding_skips_only_fully_missing_chains() {
        // katana missing but its fallback gau present: the task stays.
        let task = binding_task("crawl_katana", "katana");
        assert!(unavailable_tool_skip(&task, |name| name == "gau").is_none());
        // The whole chain missing: the task is bound out of the plan,
        // with the chain and an install path named in the reason.
        let skip = unavailable_tool_skip(&task, |_| false)
            .expect("a fully missing chain must produce a skip");
        assert_eq!(skip.task_id, "crawl_katana");
        assert!(skip.reason.contains("katana → gau → waybackurls"));
        assert!(skip.reason.contains("Install:"));
        // Internal tools are never bound, even with nothing "present".
        let internal = binding_task("flow", "httpflow");
        assert!(unavailable_tool_skip(&internal, |_| false).is_none());
        let noop = binding_task("gate", "noop");
        assert!(unavailable_tool_skip(&noop, |_| false).is_none());
        // A present tool is never bound.
        let present = binding_task("scan_nuclei", "nuclei");
        assert!(unavailable_tool_skip(&present, |_| true).is_none());
    }

    #[test]
    fn availability_binding_covers_the_whole_plan_deterministically() {
        let mut tasks: HashMap<String, BountyTask> = HashMap::new();
        tasks.insert("b".into(), binding_task("b", "nikto"));
        tasks.insert("a".into(), binding_task("a", "sqlmap"));
        tasks.insert("c".into(), binding_task("c", "httpflow"));
        let skips = tool_availability_skips(&tasks, |_| false);
        let ids: Vec<&str> = skips.iter().map(|s| s.task_id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn classify_target_distinguishes_domains_from_single_hosts() {
        let domain = classify_target("example.com");
        assert_eq!(domain.shape, TargetShape::Domain);
        assert_eq!(domain.recon_domain.as_deref(), Some("example.com"));
        assert!(domain.domain_recon_applicable);
        assert_eq!(domain.root_url, "https://example.com");

        // The benchmark case: a loopback URL is a single host, and no
        // part of it is a domain.
        let loopback = classify_target("http://127.0.0.1:3000");
        assert_eq!(loopback.shape, TargetShape::Url);
        assert_eq!(loopback.dns_host, "127.0.0.1");
        assert_eq!(loopback.recon_domain, None);
        assert!(!loopback.domain_recon_applicable);
        assert_eq!(loopback.root_url, "http://127.0.0.1:3000");

        // A URL on a public name keeps domain recon for its host.
        let named = classify_target("https://app.example.com:8443/login");
        assert_eq!(named.shape, TargetShape::Url);
        assert_eq!(named.dns_host, "app.example.com");
        assert_eq!(named.recon_domain.as_deref(), Some("app.example.com"));
        assert!(named.domain_recon_applicable);

        // Bare host:port and single-label hosts are single hosts too.
        let bare = classify_target("localhost:3000");
        assert_eq!(bare.shape, TargetShape::Url);
        assert_eq!(bare.root_url, "http://localhost:3000");
        assert!(!bare.domain_recon_applicable);
        let ip = classify_target("192.0.2.10");
        assert_eq!(ip.shape, TargetShape::Url);
        assert!(!ip.domain_recon_applicable);
    }

    #[tokio::test]
    async fn url_target_plan_skips_domain_recon_and_seeds_the_root_url() {
        // Regression (v1.1.36 Juice Shop benchmark): the plan fed the
        // raw URL to the subdomain enumerators as their domain, they
        // failed, and every downstream task starved. The plan for a
        // single-host target must contain no domain-recon steps, the
        // surface phase must be runnable immediately, and the seed URL
        // must be recorded before anything runs.
        let orch = BugBountyOrchestrator::new("http://127.0.0.1:3000");
        orch.initialize().await.unwrap();
        let tasks = orch.tasks.read().await;
        for absent in [
            "recon_subfinder",
            "recon_amass",
            "recon_assetfinder",
            "surface_gau",
            "surface_waybackurls",
            "surface_dns_watch",
        ] {
            assert!(!tasks.contains_key(absent), "{absent} must not be planned");
        }
        let httpx = tasks.get("surface_httpx").unwrap();
        assert!(
            httpx.dependencies.is_empty(),
            "surface phase must not wait on skipped recon: {:?}",
            httpx.dependencies
        );
        drop(tasks);
        assert!(
            orch.urls.read().await.contains("http://127.0.0.1:3000"),
            "the seed URL must be recorded at plan time"
        );
    }

    #[tokio::test]
    async fn skipped_steps_are_recorded_with_reasons_for_url_targets() {
        let orch = BugBountyOrchestrator::new("http://127.0.0.1:3000");
        orch.initialize().await.unwrap();
        let skipped = orch.skipped_plan_steps.read().await;
        assert!(skipped.iter().any(|s| s.task_id == "recon_subfinder"));
        assert!(skipped.iter().any(|s| s.task_id == "surface_gau"));
        assert!(
            skipped.iter().all(|s| !s.reason.is_empty()),
            "every skipped step must carry its reason"
        );
    }

    #[tokio::test]
    async fn resume_repair_drops_unplanned_tasks_and_unlinks_dependents() {
        // A state file from a pre-classification run holds the dead
        // plan: domain tools planned for a loopback URL, the surface
        // phase depending on them. Repair must remove the unplanned
        // tasks, free the dependent, and re-seed — completed work is
        // history and stays.
        let orch = BugBountyOrchestrator::new("http://127.0.0.1:3000");
        {
            let mut tasks = orch.tasks.write().await;
            let mut legacy = BountyTask {
                id: "recon_subfinder".to_string(),
                name: "legacy subfinder".to_string(),
                description: String::new(),
                tool: "subfinder".to_string(),
                params: serde_json::json!({"domain": "http://127.0.0.1:3000"}),
                phase: BountyPhase::Reconnaissance,
                completed: false,
                result: None,
                dependencies: vec![],
                priority: 1,
                estimated_duration: 60,
                retry_count: 0,
                max_retries: 3,
            };
            tasks.insert(legacy.id.clone(), legacy.clone());
            legacy.id = "surface_httpx".to_string();
            legacy.tool = "httpx".to_string();
            legacy.phase = BountyPhase::AttackSurfaceMapping;
            legacy.dependencies = vec!["recon_subfinder".to_string()];
            tasks.insert(legacy.id.clone(), legacy);
        }
        let removed = orch.repair_plan_for_profile().await;
        assert_eq!(removed, vec!["recon_subfinder".to_string()]);
        let tasks = orch.tasks.read().await;
        assert!(!tasks.contains_key("recon_subfinder"));
        assert!(
            tasks["surface_httpx"].dependencies.is_empty(),
            "the dependent must be un-linked from the removed task"
        );
        drop(tasks);
        assert!(
            orch.urls.read().await.contains("http://127.0.0.1:3000"),
            "repair re-seeds the root URL"
        );
    }

    #[tokio::test]
    async fn domain_target_plan_feeds_the_bare_domain_to_recon_tools() {
        let orch = BugBountyOrchestrator::new("https://app.example.com:8443/login");
        orch.initialize().await.unwrap();
        let tasks = orch.tasks.read().await;
        let subfinder = tasks.get("recon_subfinder").unwrap();
        assert_eq!(
            subfinder.params.get("domain").and_then(|v| v.as_str()),
            Some("app.example.com"),
            "recon tools receive the host's domain, never the raw target"
        );
        assert!(orch.skipped_plan_steps.read().await.is_empty());
    }

    #[test]
    fn vuln_class_mapping_uses_classes_not_task_ids() {
        assert_eq!(
            vuln_class_for_task("scan_sqli_all").as_deref(),
            Some("sqli")
        );
        assert_eq!(
            vuln_class_for_task("followup_authz_cross_actor_idor_1").as_deref(),
            Some("authorization")
        );
        assert_eq!(
            vuln_class_for_task("followup_xss_deep_x").as_deref(),
            Some("xss")
        );
        assert_eq!(
            vuln_class_for_task("matrix_auth_states").as_deref(),
            Some("authorization")
        );
        // Recon and bookkeeping tasks test no single class.
        assert_eq!(vuln_class_for_task("recon_subfinder"), None);
        assert_eq!(vuln_class_for_task("surface_dns_watch"), None);
    }

    #[tokio::test]
    async fn partial_task_is_ingested_but_not_completed() {
        let orch = BugBountyOrchestrator::new("owned.example");
        orch.initialize().await.unwrap();
        orch.record_partial_task("recon_subfinder", "https://owned.example/a".to_string())
            .await
            .unwrap();
        {
            let tasks = orch.tasks.read().await;
            let task = tasks.get("recon_subfinder").unwrap();
            assert!(!task.completed, "partial coverage must not complete a task");
            assert!(task.result.is_some(), "partial output is still ingested");
        }
        orch.complete_task("recon_amass", "done".to_string())
            .await
            .unwrap();
        let tasks = orch.tasks.read().await;
        assert!(tasks.get("recon_amass").unwrap().completed);
    }

    #[tokio::test]
    async fn replan_from_gaps_pulls_matching_task_earlier() {
        use crate::alphacode_security_core::effort_planner::{
            ImpactTier, OracleStrength, StateDepth,
        };
        let orch = BugBountyOrchestrator::new("owned.example");
        orch.initialize().await.unwrap();
        orch.gap_audit.write().await.insert(AuditCell::new(
            "owned.example",
            "sqli",
            CellState::Unreached,
            ImpactTier::Severe,
            StateDepth::Stateless,
            OracleStrength::Direct,
        ));
        {
            let mut tasks = orch.tasks.write().await;
            tasks.insert(
                "scan_sqli_deep".to_string(),
                BountyTask {
                    id: "scan_sqli_deep".to_string(),
                    name: "Deep SQLi pass".to_string(),
                    description: String::new(),
                    tool: "sqlmap".to_string(),
                    params: serde_json::json!({}),
                    phase: BountyPhase::VulnerabilityDiscovery,
                    completed: false,
                    result: None,
                    dependencies: vec![],
                    priority: 90,
                    estimated_duration: 120,
                    retry_count: 0,
                    max_retries: 1,
                },
            );
        }
        let plan = orch.replan_from_gaps().await;
        assert!(
            plan.ordered.iter().any(|p| p.id == "sqli"),
            "effort plan must rank the open sqli gap"
        );
        let after = orch
            .tasks
            .read()
            .await
            .get("scan_sqli_deep")
            .unwrap()
            .priority;
        assert!(
            after < 90,
            "effort plan must pull the sqli task earlier, got priority {after}"
        );
    }

    #[test]
    fn fallback_walks_deep_chains_and_returns_original_when_all_missing() {
        // sqlmap -> nuclei -> httpx -> curl: with the whole chain missing the
        // original tool name comes back so the caller can report it.
        let resolved = resolve_tool_with_availability("sqlmap", |_| false);
        assert_eq!(resolved, "sqlmap");
        // And with only the last hop installed, the walk reaches it.
        let resolved = resolve_tool_with_availability("sqlmap", |name| name == "curl");
        assert_eq!(resolved, "curl");
    }

    #[tokio::test]
    async fn state_changing_tasks_serialize_and_do_not_retry() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let orch = BugBountyOrchestrator::new("owned.example");
        orch.initialize().await.unwrap();
        let mut selected = orch.get_tasks_for_phase(BountyPhase::Reconnaissance).await;
        selected.truncate(2);
        {
            let mut tasks = orch.tasks.write().await;
            tasks.clear();
            for mut task in selected {
                task.tool = "custom_mutation".into();
                tasks.insert(task.id.clone(), task);
            }
        }
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let calls = AtomicUsize::new(0);
        let results = orch
            .execute_phase_tasks(BountyPhase::Reconnaissance, |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                let count = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(count, Ordering::SeqCst);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
                Err(anyhow::anyhow!("connection reset by peer"))
            })
            .await;
        assert_eq!(results.len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn canaries_surround_the_actual_probe_execution() {
        let orchestrator = BugBountyOrchestrator::new("owned.example");
        let order = std::sync::Mutex::new(Vec::new());
        let verdict = orchestrator
            .probe_block(
                "s",
                "c",
                || async {
                    order.lock().unwrap().push("canary");
                    true
                },
                || async {
                    order.lock().unwrap().push("probe");
                    vec![(
                        "s".into(),
                        ControlOutcome::ControlWorks,
                        "control held".into(),
                    )]
                },
            )
            .await;
        assert_eq!(verdict, CanaryVerdict::Valid);
        assert_eq!(*order.lock().unwrap(), vec!["canary", "probe", "canary"]);
    }

    #[tokio::test]
    async fn failed_pre_canary_prevents_probe_dispatch() {
        let orchestrator = BugBountyOrchestrator::new("owned.example");
        let verdict = orchestrator
            .probe_block(
                "s",
                "c",
                || async { false },
                || async {
                    panic!("probe must not run with invalid fixtures");
                },
            )
            .await;
        assert_eq!(verdict, CanaryVerdict::Invalid);
    }

    #[tokio::test]
    async fn test_orchestrator_creation() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        assert_eq!(orchestrator.target, "example.com");
    }

    #[tokio::test]
    async fn test_orchestrator_initialize() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let tasks = orchestrator.get_pending_tasks().await;
        assert!(!tasks.is_empty());
    }

    #[tokio::test]
    async fn test_phase_advancement() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let phase = orchestrator.get_current_phase().await;
        assert_eq!(phase, BountyPhase::Reconnaissance);
        orchestrator.advance_phase().await.unwrap();
        let phase = orchestrator.get_current_phase().await;
        assert_eq!(phase, BountyPhase::AttackSurfaceMapping);
    }

    /// Regression: a drained task graph is not a covered class universe.
    ///
    /// The fixed `initialize` graph plans ~13 classes while the shipped
    /// checklist names 102, so before this gate a hunt reported
    /// `surface_exhausted` with the majority of classes never reached. The
    /// stop decision must stay open while any class is still not-tried.
    #[tokio::test]
    async fn stop_decision_stays_open_while_classes_are_untried() {
        let orch = BugBountyOrchestrator::new("example.com");
        // No tasks and no coverage: every checklist class is untried.
        assert!(
            orch.unreached_checklist_classes().await > 0,
            "a fresh hunt has the whole class universe outstanding"
        );
        assert_eq!(
            orch.stop_decision(0).await,
            StopReason::CoverageIncomplete,
            "a surface with untried classes is not exhausted"
        );
    }

    /// Regression: the report, the stop decision and the planner must agree.
    ///
    /// `coverage_checklist_section` (the report) used to build its own
    /// checklist from execution coverage and findings only, while
    /// `unreached_checklist_classes` (the stop decision) also folded in
    /// gap-audit cells. A class closed by a control-ledger verdict therefore
    /// counted as reached for the stop decision and still rendered as
    /// untouched in the report — two published views of one run contradicting
    /// each other about coverage.
    #[tokio::test]
    async fn report_and_stop_decision_share_one_coverage_accounting() {
        let orch = BugBountyOrchestrator::new("example.com");
        let before = orch.unreached_checklist_classes().await;
        assert!(before > 0, "a fresh hunt has untried classes");

        // Close one class through the gap audit only — no execution-coverage
        // record and no finding names it, so only the shared accounting can
        // see it.
        {
            let mut audit = orch.gap_audit.write().await;
            audit.insert(crate::alphacode_security_core::gap_audit::AuditCell::new(
                "example.com",
                "graphql",
                crate::alphacode_security_core::gap_audit::CellState::TestedHolds,
                crate::alphacode_security_core::effort_planner::ImpactTier::Serious,
                crate::alphacode_security_core::effort_planner::StateDepth::Authenticated,
                crate::alphacode_security_core::effort_planner::OracleStrength::Direct,
            ));
        }

        let after = orch.unreached_checklist_classes().await;
        assert_eq!(
            after,
            before - 1,
            "the audit verdict must retire the class for the stop decision"
        );

        // The rendered report section must reflect the same verdict.
        let section = orch.coverage_checklist_section().await;
        let checklist = orch.accounted_checklist().await;
        assert_eq!(
            checklist.status("graphql"),
            Some(crate::alphacode_security_core::coverage_checklist::ClassStatus::Tried),
            "the report must not contradict the stop decision about graphql"
        );
        assert!(
            !section.is_empty(),
            "the report still renders the class checklist"
        );
    }

    /// A class ruled out *with a reason* is accounted for, not outstanding: a
    /// documented exclusion must not trap a hunt in `coverage_incomplete`.
    #[tokio::test]
    async fn ruled_out_classes_do_not_block_the_stop_decision() {
        let orch = BugBountyOrchestrator::new("example.com");
        let before = orch.unreached_checklist_classes().await;
        // Close one class with a real reason.
        {
            let mut audit = orch.gap_audit.write().await;
            for class in crate::alphacode_security_core::coverage_checklist::checklist_classes() {
                let cell = crate::alphacode_security_core::gap_audit::AuditCell::new(
                    "example.com",
                    class.slug.clone(),
                    crate::alphacode_security_core::gap_audit::CellState::Unreached,
                    crate::alphacode_security_core::effort_planner::ImpactTier::Serious,
                    crate::alphacode_security_core::effort_planner::StateDepth::Stateless,
                    crate::alphacode_security_core::effort_planner::OracleStrength::Direct,
                );
                audit.insert(cell);
            }
        }
        // The audit cells are Unreached, so they do not reduce the count yet:
        // unreached is still a gap.
        assert_eq!(orch.unreached_checklist_classes().await, before);
        // A covered cell is reached and stops being a gap.
        {
            let mut audit = orch.gap_audit.write().await;
            let cell = crate::alphacode_security_core::gap_audit::AuditCell::new(
                "example.com",
                "sqli",
                crate::alphacode_security_core::gap_audit::CellState::TestedHolds,
                crate::alphacode_security_core::effort_planner::ImpactTier::Critical,
                crate::alphacode_security_core::effort_planner::StateDepth::Authenticated,
                crate::alphacode_security_core::effort_planner::OracleStrength::Direct,
            );
            audit.insert(cell);
        }
        assert_eq!(
            orch.unreached_checklist_classes().await,
            before - 1,
            "a covered cell retires its class from the outstanding set"
        );
    }

    /// The class × asset planner must generate tasks for untried classes on
    /// discovered assets, and must never duplicate one (deterministic ids).
    #[tokio::test]
    async fn class_matrix_planner_emits_tasks_and_does_not_duplicate() {
        let orch = BugBountyOrchestrator::new("example.com");
        orch.record_url("https://example.com/api/orders").await;

        let first = orch.plan_class_matrix_tasks().await;
        assert!(
            !first.is_empty(),
            "a fresh hunt on a discovered asset must plan class tasks"
        );
        assert!(
            first.iter().all(|t| t.id.starts_with("matrix_")),
            "generated ids carry the matrix_ prefix"
        );
        assert!(
            first
                .iter()
                .any(|t| t.params["asset"] == "https://example.com/api/orders"),
            "the discovered asset must be one of the planned targets"
        );

        let first_ids: std::collections::HashSet<String> =
            first.iter().map(|t| t.id.clone()).collect();
        let count_first = orch.tasks.read().await.len();
        let second = orch.plan_class_matrix_tasks().await;
        // A second call may add *more* classes (the per-call cap means the
        // asset × class cross product is filled across several calls), but it
        // must never re-emit an id that already exists.
        for task in &second {
            assert!(
                !first_ids.contains(&task.id),
                "second call re-emitted an existing id: {}",
                task.id
            );
        }
        assert_eq!(
            orch.tasks.read().await.len(),
            count_first + second.len(),
            "the graph grows by exactly the new tasks, with no duplicates"
        );
        // Exhausting the cross product: repeated calls converge to no new work.
        let mut added = second.len();
        let mut rounds = 0;
        while added > 0 && rounds < 20 {
            added = orch.plan_class_matrix_tasks().await.len();
            rounds += 1;
        }
        assert!(
            orch.plan_class_matrix_tasks().await.is_empty(),
            "once every (asset × untried class) pair is planned, calls are no-ops"
        );
    }

    /// Regression: agent-directed work must never be treated as a runnable
    /// probe.
    ///
    /// The planner used to emit (asset x class) jobs with `tool:
    /// "skill_manage"`, which is not a scanner binary and has no input
    /// hydration. The executor resolves the tool first, so every one of those
    /// tasks failed permanently with "tool not found and no fallback", and a
    /// failed task is never marked completed -- so `stop_decision` could never
    /// reach `SurfaceExhausted`. The hunt ended reporting outstanding work
    /// forever while not a single class had actually been probed.
    #[tokio::test]
    async fn a_fresh_asset_gets_its_full_breadth_first_class_sweep() {
        // The point of the expanded checklist is that a single asset is swept
        // across the *whole* class universe before depth begins. One planning
        // call must therefore cover every shipped class on the primary asset,
        // not a rotation of a few classes, and every planned job must map back
        // to its class so its outcome can close the ledger cell.
        let orch = BugBountyOrchestrator::new("example.com");
        let planned = orch.plan_class_matrix_tasks().await;
        let shipped = crate::alphacode_security_core::coverage_checklist::checklist_classes();
        assert!(
            planned.len() >= shipped.len(),
            "one planning call must cover the class universe: {} jobs < {} classes",
            planned.len(),
            shipped.len()
        );
        // Every shipped class has a job for the primary asset.
        for class in shipped {
            let id_prefix = format!("matrix_{}_", class.slug);
            assert!(
                planned.iter().any(|t| t.id.starts_with(&id_prefix)),
                "class '{}' was not planned on the primary asset",
                class.slug
            );
        }
        // And every planned job resolves back to a real class, so coverage can
        // close rather than pinning on an unmappable task id.
        for task in &planned {
            let class = vuln_class_for_task(&task.id)
                .unwrap_or_else(|| panic!("task '{}' maps to no class", task.id));
            assert!(
                shipped.iter().any(|c| c.slug == class),
                "task '{}' mapped to unknown class '{}'",
                task.id,
                class
            );
        }
    }

    #[tokio::test]
    async fn agent_directed_work_is_not_a_probe_and_does_not_pin_the_stop_decision() {
        let orch = BugBountyOrchestrator::new("example.com");
        orch.record_url("https://example.com/api/orders").await;
        let planned = orch.plan_class_matrix_tasks().await;
        assert!(!planned.is_empty(), "the matrix planner owes class work");
        assert!(
            planned
                .iter()
                .all(|task| task.tool == AGENT_DIRECTED_TASK_TOOL),
            "class work must be marked agent-directed, not given a scanner name"
        );

        // None of it is selectable, runnable, or reported as a pending probe.
        let ready = orch.get_ready_tasks().await;
        assert!(
            ready
                .iter()
                .all(|task| task.tool != AGENT_DIRECTED_TASK_TOOL),
            "agent-directed work must never be selected as a probe"
        );
        let phase = orch
            .get_tasks_for_phase(BountyPhase::VulnerabilityDiscovery)
            .await;
        assert!(
            phase
                .iter()
                .all(|task| task.tool != AGENT_DIRECTED_TASK_TOOL),
            "the phase loop must not see work it cannot execute"
        );
        let pending = orch.get_pending_tasks().await;
        assert!(
            pending
                .iter()
                .all(|task| task.tool != AGENT_DIRECTED_TASK_TOOL),
            "agent-directed work is not a pending probe"
        );

        // It is still published to the agent, ranked, so the coverage intent
        // survives the correction rather than being silently dropped.
        let worklist = orch.agent_worklist(10).await;
        assert_eq!(
            worklist.len(),
            planned.len().min(10),
            "the ranked work list contains the planned agent-directed jobs"
        );
        assert!(
            worklist
                .iter()
                .all(|task| task.params["vuln_class"].is_string()
                    && task.params["asset"].is_string()),
            "each job names its class and asset"
        );

        // The stop decision must get past its pending-probe branch. Untried
        // classes still hold it open, but it must name coverage -- not a
        // phantom runnable task -- as the reason.
        assert_eq!(
            orch.stop_decision(0).await,
            StopReason::CoverageIncomplete,
            "the run must report untried coverage, not outstanding probe work"
        );
    }

    /// The work list ranks the highest-ceiling class first, using the same
    /// profile the gap audit uses, so the three views never disagree about
    /// what matters.
    #[tokio::test]
    async fn agent_worklist_ranks_high_impact_classes_first() {
        let orch = BugBountyOrchestrator::new("example.com");
        orch.record_url("https://example.com/api/orders").await;
        orch.plan_class_matrix_tasks().await;
        let worklist = orch.agent_worklist(500).await;
        assert!(worklist.len() > 1, "several classes are outstanding");
        let weights: Vec<f64> = worklist
            .iter()
            .map(|task| {
                crate::alphacode_security_core::gap_audit::class_cell_profile(
                    task.params["vuln_class"].as_str().unwrap_or_default(),
                )
                .0
                .base()
            })
            .collect();
        assert!(
            weights.windows(2).all(|pair| pair[0] >= pair[1]),
            "impact weight must be non-increasing: {weights:?}"
        );
        // A critical class (injection) outranks a hardening-only one.
        let first = worklist[0].params["vuln_class"]
            .as_str()
            .unwrap_or_default();
        let last = worklist
            .last()
            .and_then(|task| task.params["vuln_class"].as_str())
            .unwrap_or_default();
        assert_ne!(first, last, "the ranking must actually order classes");
    }

    /// A class the run accounted for must leave the work list: the work list is
    /// "what is still owed", so it has to consume the same evidence the stop
    /// decision does.
    #[tokio::test]
    async fn agent_worklist_drops_accounted_classes() {
        use crate::alphacode_security_core::effort_planner::{
            ImpactTier, OracleStrength, StateDepth,
        };
        use crate::alphacode_security_core::gap_audit::{AuditCell, CellState};

        let orch = BugBountyOrchestrator::new("example.com");
        orch.record_url("https://example.com/api/orders").await;
        orch.plan_class_matrix_tasks().await;
        assert!(
            orch.agent_worklist(500)
                .await
                .iter()
                .any(|task| task.params["vuln_class"].as_str() == Some("sqli")),
            "sqli is outstanding before it is tested"
        );
        orch.gap_audit.write().await.insert(AuditCell::new(
            "example.com",
            "sqli",
            CellState::TestedHolds,
            ImpactTier::Critical,
            StateDepth::Authenticated,
            OracleStrength::Direct,
        ));
        let worklist = orch.agent_worklist(500).await;
        assert!(!worklist.is_empty(), "the other classes remain outstanding");
        assert!(
            worklist
                .iter()
                .all(|task| task.params["vuln_class"].as_str() != Some("sqli")),
            "an accounted class is no longer outstanding: {worklist:?}"
        );
    }

    /// `asset_task_suffix` must be deterministic and collision-resistant for
    /// locators that collapse to the same readable prefix.
    #[test]
    fn asset_task_suffix_is_deterministic_and_distinct() {
        assert_eq!(
            asset_task_suffix("https://a.example/x"),
            asset_task_suffix("https://a.example/x")
        );
        assert_ne!(
            asset_task_suffix("https://a/b"),
            asset_task_suffix("https://a.b"),
            "visually similar locators must not collide"
        );
    }

    #[tokio::test]
    async fn test_task_completion() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        orchestrator
            .complete_task("recon_subfinder", "Found 10 subdomains".to_string())
            .await
            .unwrap();
        let completed = orchestrator.get_completed_tasks().await;
        assert_eq!(completed.len(), 1);
    }

    /// A typo'd or stale task id used to return `Ok(())`, which is
    /// indistinguishable from success — the CLI `?`s on this and cannot tell.
    #[tokio::test]
    async fn completing_an_unknown_task_is_an_error() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let err = orchestrator
            .complete_task("recon_subfindr", "typo'd id".to_string())
            .await
            .expect_err("unknown task must not report success");
        assert!(err.to_string().contains("unknown task"), "{err}");
        assert!(
            orchestrator.get_completed_tasks().await.is_empty(),
            "a failed completion must not mark anything done"
        );
    }

    fn task(id: &str, phase: BountyPhase, deps: &[&str]) -> BountyTask {
        BountyTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            tool: "noop".to_string(),
            params: serde_json::json!({}),
            phase,
            completed: false,
            result: None,
            dependencies: deps.iter().map(|d| (*d).to_string()).collect(),
            priority: 1,
            estimated_duration: 0,
            retry_count: 0,
            max_retries: 0,
        }
    }

    /// `execute_phase_tasks` used to run every task in the phase at once,
    /// ignoring `dependencies`. This pins that a dependent task does not start
    /// before its prerequisite has completed.
    #[tokio::test]
    async fn phase_tasks_respect_declared_dependencies() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let orchestrator = BugBountyOrchestrator::new("example.com");
        let phase = BountyPhase::AttackSurfaceMapping;
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert("root".into(), task("root", phase, &[]));
            tasks.insert("child".into(), task("child", phase, &["root"]));
        }

        // `root` yields for long enough that an unordered scheduler would
        // certainly start `child` first, so the flag distinguishes the two
        // behaviours deterministically rather than by luck.
        let root_finished = Arc::new(AtomicBool::new(false));
        let child_saw_root_done = Arc::new(AtomicUsize::new(0));
        let (finished, observed) = (Arc::clone(&root_finished), Arc::clone(&child_saw_root_done));

        let results = orchestrator
            .execute_phase_tasks(phase, move |t: &BountyTask| {
                let finished = Arc::clone(&finished);
                let observed = Arc::clone(&observed);
                let id = t.id.clone();
                async move {
                    if id == "root" {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        finished.store(true, Ordering::SeqCst);
                    } else {
                        // Record the flag as observed, so 1 means "root was
                        // already finished" and 0 means "child ran too early".
                        observed.store(
                            usize::from(finished.load(Ordering::SeqCst)),
                            Ordering::SeqCst,
                        );
                    }
                    Ok::<String, anyhow::Error>(format!("ran {id}"))
                }
            })
            .await;

        assert_eq!(results.len(), 2, "both tasks should have run: {results:?}");
        assert_eq!(
            child_saw_root_done.load(Ordering::SeqCst),
            1,
            "`child` must not start until `root` has completed"
        );
        assert_eq!(orchestrator.get_completed_tasks().await.len(), 2);
    }

    /// A prerequisite that fails terminally releases its dependents rather than
    /// starving them: the dependent runs on seed-built inputs and both the
    /// failure and the released run are reported. Before v1.1.37 a permanently
    /// failed dependency made every dependent unready, so the phase reported
    /// work as blocked that could still have made progress.
    #[tokio::test]
    async fn a_failed_prerequisite_releases_its_dependent_and_both_are_reported() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let phase = BountyPhase::VulnerabilityDiscovery;
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert("parent".into(), task("parent", phase, &[]));
            tasks.insert("child".into(), task("child", phase, &["parent"]));
        }

        let results = orchestrator
            .execute_phase_tasks(phase, |t: &BountyTask| {
                // The task reference must not escape into the returned future:
                // `Fut` is a single concrete type, so an `async move` block that
                // captured `t` would tie the future to the caller's borrow
                // lifetime. Copy the id out first.
                let id = t.id.clone();
                async move {
                    if id == "parent" {
                        Err(anyhow::anyhow!("deliberate failure"))
                    } else {
                        Ok::<String, anyhow::Error>("released".to_string())
                    }
                }
            })
            .await;

        assert_eq!(
            results.len(),
            2,
            "both the failed prerequisite and its released dependent must be reported: {results:?}"
        );
        let parent = results
            .iter()
            .find(|(id, _)| id == "parent")
            .expect("parent");
        assert!(
            parent.1.is_err(),
            "the failed prerequisite is reported as an error"
        );
        let child = results.iter().find(|(id, _)| id == "child").expect("child");
        assert!(
            child.1.is_ok(),
            "a dependent of a terminally failed prerequisite must run, not be left blocked: {child:?}"
        );
    }

    /// Re-running a phase must not report already-completed tasks as blocked.
    #[tokio::test]
    async fn a_resumed_phase_does_not_reflag_completed_tasks() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let phase = BountyPhase::Reconnaissance;
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert("already".into(), task("already", phase, &[]));
        }
        orchestrator
            .complete_task("already", "done earlier".to_string())
            .await
            .expect("task is registered");

        let results = orchestrator
            .execute_phase_tasks(phase, |_t: &BountyTask| async move {
                Ok::<String, anyhow::Error>("ok".to_string())
            })
            .await;

        assert!(
            results.is_empty(),
            "nothing was pending, so nothing should be reported: {results:?}"
        );
    }

    /// A failed phase used to be logged and silently treated as successful,
    /// allowing the driver to advance into dependent testing/reporting phases.
    #[tokio::test]
    async fn workflow_stops_on_failed_or_blocked_phase_tasks() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert(
                "first".into(),
                task("first", BountyPhase::Reconnaissance, &[]),
            );
            tasks.insert(
                "later".into(),
                task("later", BountyPhase::AttackSurfaceMapping, &["first"]),
            );
        }
        let later_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = std::sync::Arc::clone(&later_ran);
        let result = orchestrator
            .run_parallel_workflow(move |task: &BountyTask| {
                let observed = std::sync::Arc::clone(&observed);
                let id = task.id.clone();
                async move {
                    if id == "first" {
                        Err(anyhow::anyhow!("transient network error not retryable"))
                    } else {
                        observed.store(true, std::sync::atomic::Ordering::SeqCst);
                        Ok("unexpected later phase".to_string())
                    }
                }
            })
            .await;

        let error = result.expect_err("failed phase must not report a successful workflow");
        assert!(
            error.to_string().contains("hypotheses could not be tested"),
            "{error}"
        );
        // The dependent of a terminally failed prerequisite is released and
        // runs (v1.1.37): it must not be left silently blocked. The workflow
        // still reports the failure above, so a released dependent is never
        // mistaken for coverage the phase actually earned.
        assert!(
            later_ran.load(std::sync::atomic::Ordering::SeqCst),
            "a dependent of a terminally failed prerequisite must be released, not starved"
        );
        // The released dependent moves the display phase (that is how the UI
        // shows progress), but the workflow still returned an error above, so
        // an unresolved phase never reports as complete.
        assert_ne!(
            orchestrator.get_current_phase().await,
            BountyPhase::Complete,
            "an unresolved workflow must not mark the run complete"
        );
    }

    #[test]
    fn final_results_by_task_keeps_only_the_last_attempt() {
        let collapsed = final_results_by_task(vec![
            (
                "flaky".to_string(),
                Err(anyhow::anyhow!("connection reset")),
            ),
            ("other".to_string(), Ok("done".to_string())),
            ("flaky".to_string(), Ok("recovered".to_string())),
        ]);
        assert_eq!(collapsed.len(), 2, "one entry per task: {collapsed:?}");
        let flaky = collapsed
            .iter()
            .find(|(id, _)| id == "flaky")
            .expect("flaky task");
        assert!(
            matches!(&flaky.1, Ok(text) if text == "recovered"),
            "the final (successful) attempt must supersede the first Err: {flaky:?}"
        );
    }

    /// Regression: a task that fails, retries and succeeds used to keep
    /// its first `Err` in the phase results, so `run_parallel_workflow`
    /// counted it as failed and aborted the workflow.
    #[tokio::test]
    async fn a_task_that_retries_and_succeeds_reports_only_its_final_success() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};

        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut flaky = task("flaky", BountyPhase::Reconnaissance, &[]);
            // Only replay-safe tools are retried; subfinder is one.
            flaky.tool = "subfinder".to_string();
            flaky.max_retries = 2;
            tasks.insert("flaky".into(), flaky);
        }

        let attempts = Arc::new(AtomicU32::new(0));
        let results = orchestrator
            .execute_phase_tasks(BountyPhase::Reconnaissance, {
                let attempts = Arc::clone(&attempts);
                move |_task: &BountyTask| {
                    let attempts = Arc::clone(&attempts);
                    async move {
                        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            Err(anyhow::anyhow!("connection reset by peer"))
                        } else {
                            Ok("recovered".to_string())
                        }
                    }
                }
            })
            .await;

        assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry must run");
        assert_eq!(
            results.len(),
            1,
            "only the final result per task counts: {results:?}"
        );
        assert!(
            results[0].1.is_ok(),
            "the surviving result must be the successful retry: {results:?}"
        );
    }

    /// Same regression at the workflow level: the phase tally in
    /// `run_parallel_workflow` must not abort on the superseded `Err`.
    #[tokio::test]
    async fn workflow_succeeds_when_a_task_retries_and_succeeds() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};

        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut flaky = task("flaky", BountyPhase::Reconnaissance, &[]);
            flaky.tool = "subfinder".to_string();
            flaky.max_retries = 2;
            tasks.insert("flaky".into(), flaky);
        }

        let attempts = Arc::new(AtomicU32::new(0));
        let result = orchestrator
            .run_parallel_workflow({
                let attempts = Arc::clone(&attempts);
                move |task: &BountyTask| {
                    let attempts = Arc::clone(&attempts);
                    let id = task.id.clone();
                    async move {
                        if id == "flaky" && attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            Err(anyhow::anyhow!("connection reset by peer"))
                        } else {
                            Ok(format!("ran {id}"))
                        }
                    }
                }
            })
            .await;

        assert!(
            result.is_ok(),
            "a task that retried and succeeded must not fail the workflow: {result:?}"
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "one retry must run");
    }

    /// `get_summary` read five accumulators that nothing ever wrote, so every
    /// summary reported zeros regardless of what recon found.
    #[tokio::test]
    async fn completing_a_task_populates_the_summary() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut t = task("recon", BountyPhase::Reconnaissance, &[]);
            t.tool = "subfinder".into();
            tasks.insert("recon".into(), t);
        }

        orchestrator
            .complete_task(
                "recon",
                "api.example.com\nadmin.example.com\nnot a hostname!!\n".to_string(),
            )
            .await
            .expect("registered");

        let summary = orchestrator.get_summary().await;
        assert_eq!(
            summary.subdomains_found, 2,
            "valid subdomains should be counted and the junk line dropped: {summary:?}"
        );
    }

    #[tokio::test]
    async fn summary_counts_each_discovery_kind() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator
            .ingest_tool_output("naabu", "example.com:80\n443/tcp open https\nnotaport\n")
            .await;
        orchestrator
            .ingest_tool_output("httpx", "https://example.com:8443\n")
            .await;
        orchestrator
            .ingest_tool_output("gau", "https://example.com/a\nftp://example.com/b\n")
            .await;
        orchestrator
            .ingest_tool_output(
                "nuclei",
                "[high] id: exposed-admin-panel\nplain text line\n",
            )
            .await;

        let summary = orchestrator.get_summary().await;
        // naabu contributes 80 and 443 (the "443/tcp open https" form), httpx
        // contributes 8443.
        assert_eq!(summary.ports_found, 3, "80, 443 and 8443: {summary:?}");
        assert_eq!(
            summary.urls_found, 2,
            "the httpx URL and the gau URL: {summary:?}"
        );
        assert_eq!(
            summary.vulnerabilities_found, 1,
            "one marker line: {summary:?}"
        );
    }

    #[tokio::test]
    async fn host_and_port_parsing_handles_the_awkward_forms() {
        assert_eq!(
            split_host_port("https://example.com:8443/path?q=1"),
            Some(("example.com".to_string(), 8443))
        );
        assert_eq!(
            split_host_port("[::1]:8080"),
            Some(("[::1]".to_string(), 8080))
        );
        assert_eq!(split_host_port("example.com"), None);

        assert_eq!(parse_port("443/tcp open https"), Some(443));
        assert_eq!(parse_port("example.com:22"), Some(22));
        assert_eq!(parse_port("no ports here"), None);
        assert_eq!(parse_port("0"), None);

        assert!(is_hostname("api.example.com"));
        assert!(!is_hostname("not a hostname"));
        assert!(!is_hostname("localhost"));
        assert!(!is_hostname("http://example.com/x"));
    }

    // --- evidence gate + stopping -----------------------------------------

    use crate::alphacode_security_core::proof::{BaselineComparison, ProofStep};

    fn exchange(method: &str, url: &str, status: u16, body: &str) -> HttpExchange {
        HttpExchange {
            method: method.to_string(),
            url: url.to_string(),
            request_body: None,
            status,
            response_headers: Vec::new(),
            response_body: Some(body.to_string()),
            request_header_names: Vec::new(),
            source_tool: "httpflow".to_string(),
        }
    }

    fn proof_for(exchange: HttpExchange, baseline: HttpExchange) -> ProofObject {
        ProofObject {
            finding_id: "f1".into(),
            test_exchange: Some(exchange.clone()),
            reproduction: vec![ProofStep {
                action: "GET /api/search?q=1".into(),
                expected_observation: "a SQL error".into(),
                tool: Some("httpflow".into()),
            }],
            expected_behavior: "400 bad request".into(),
            observed_behavior: "500 with a SQL syntax error".into(),
            effect: Some(
                crate::alphacode_security_core::proof::ProofEffect::BodyMarker {
                    marker: "SQL syntax error".into(),
                },
            ),
            baseline: Some(BaselineComparison::new(
                "unauthenticated",
                baseline,
                exchange,
            )),
        }
    }

    /// A scanner keyword match is a candidate, not a finding. Nothing is
    /// promoted without a proof that verifies against observed exchanges.
    #[tokio::test]
    async fn scanner_output_produces_candidates_not_findings() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator
            .ingest_tool_output("nuclei", "[high] id: exposed-admin-panel\n")
            .await;

        let summary = orchestrator.get_summary().await;
        assert_eq!(summary.vulnerabilities_found, 1, "{summary:?}");
        assert_eq!(
            summary.verified_findings_found, 0,
            "a keyword match on scanner output must not become a verified finding"
        );
    }

    /// A proof citing a request that was never observed is rejected.
    #[tokio::test]
    async fn an_unobserved_proof_is_not_recorded_as_a_finding() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let treatment = exchange(
            "GET",
            "https://example.com/api/search?q=1",
            500,
            "SQL syntax error",
        );
        let baseline = exchange("GET", "https://example.com/api/search", 403, "forbidden");

        let verdict = orchestrator
            .record_verified_finding("f1", proof_for(treatment, baseline))
            .await;
        assert!(!verdict.verified, "{verdict:?}");
        assert_eq!(orchestrator.verified_finding_count().await, 0);
    }

    /// A proof backed by a genuinely observed exchange is recorded.
    #[tokio::test]
    async fn an_observed_proof_is_recorded_as_a_finding() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let treatment = exchange(
            "GET",
            "https://example.com/api/search?q=1",
            500,
            "SQL syntax error",
        );
        let baseline = exchange("GET", "https://example.com/api/search", 403, "forbidden");
        assert!(orchestrator.record_exchange(treatment.clone()).await);
        assert!(orchestrator.record_exchange(baseline.clone()).await);

        let verdict = orchestrator
            .record_verified_finding("f1", proof_for(treatment, baseline))
            .await;
        assert!(verdict.verified, "{verdict:?}");
        assert_eq!(orchestrator.verified_finding_count().await, 1);
    }

    /// Recording the same exchange twice must not double-count; the store is
    /// the dedupe point for what was actually observed.
    #[tokio::test]
    async fn duplicate_exchanges_are_not_recorded_twice() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        let e = exchange("GET", "https://example.com/a", 403, "x");
        assert!(orchestrator.record_exchange(e.clone()).await);
        assert!(!orchestrator.record_exchange(e).await);
        assert_eq!(orchestrator.get_summary().await.exchanges_observed, 1);
    }

    /// Mark every class on the shipped checklist as reached, so a test can
    /// exercise the "surface exhausted" path without the class-coverage gate
    /// holding the decision open. Uses the audit matrix, which is the same
    /// accounting `unreached_checklist_classes` reads.
    async fn close_every_checklist_class(orch: &BugBountyOrchestrator) {
        use crate::alphacode_security_core::effort_planner::{
            ImpactTier, OracleStrength, StateDepth,
        };
        let mut audit = orch.gap_audit.write().await;
        for class in crate::alphacode_security_core::coverage_checklist::checklist_classes() {
            audit.insert(AuditCell::new(
                "example.com",
                class.slug.clone(),
                CellState::TestedHolds,
                ImpactTier::Serious,
                StateDepth::Stateless,
                OracleStrength::Direct,
            ));
        }
    }

    #[tokio::test]
    async fn stopping_reports_why_it_stopped() {
        let orchestrator = BugBountyOrchestrator::new("example.com");

        // An empty task graph with an unexamined class universe is not
        // "exhausted": the class checklist still names classes nothing reached,
        // so the honest disposition is `coverage_incomplete`. (Before the
        // checklist gate this returned `surface_exhausted` while most classes
        // had never been attempted.)
        assert_eq!(
            orchestrator.stop_decision(0).await,
            StopReason::CoverageIncomplete
        );

        // Pending work whose prerequisite can never run: blocked. The dependency is
        // absent from the task map entirely, which is the end state after a
        // prerequisite is removed or a resumed run references a task that no
        // longer exists — `child` can never become ready.
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert(
                "child".into(),
                task("child", BountyPhase::Reconnaissance, &["prereq"]),
            );
        }
        assert_eq!(orchestrator.stop_decision(0).await, StopReason::Blocked);

        // With the unreachable work cleared and every class accounted for, the
        // surface is genuinely exhausted rather than merely blocked.
        orchestrator
            .complete_task("child", "done".to_string())
            .await
            .expect("registered");
        close_every_checklist_class(&orchestrator).await;
        assert_eq!(
            orchestrator.stop_decision(0).await,
            StopReason::SurfaceExhausted
        );
    }

    /// Runnable surface means "keep going", regardless of how long the run has
    /// already been going — stopping is not on a timer.
    #[tokio::test]
    async fn runnable_surface_means_continue() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert("a".into(), task("a", BountyPhase::Reconnaissance, &[]));
        }
        assert_eq!(
            orchestrator.stop_decision(0).await,
            StopReason::Continue,
            "with a runnable task there is productive surface left"
        );
        assert_eq!(orchestrator.stop_decision(99).await, StopReason::Continue);
    }

    /// No-new-signal only takes effect once the surface is actually gone, so
    /// an early dry patch cannot end a hunt that still has work to do.
    #[tokio::test]
    async fn no_new_signal_requires_the_surface_to_be_gone() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert("a".into(), task("a", BountyPhase::Reconnaissance, &[]));
        }
        assert_eq!(
            orchestrator.stop_decision(5).await,
            StopReason::Continue,
            "dried up while work remains must not stop the hunt"
        );

        // Surface now exhausted and the run has dried up: report the cause.
        // Every class must also be accounted for — a drained task graph alone
        // is not a covered class universe.
        orchestrator
            .complete_task("a", "done".to_string())
            .await
            .expect("registered");
        close_every_checklist_class(&orchestrator).await;
        assert_eq!(
            orchestrator.stop_decision(5).await,
            StopReason::SurfaceExhausted
        );
    }

    /// The adaptive cycle is fed by every recorded wave: one evidence
    /// item per task outcome and one trajectory step naming the task.
    /// Before this wiring the cycle was constructed but never fed, so
    /// its ranking and stopping judgement ran on an empty history.
    #[tokio::test]
    async fn adaptive_cycle_is_fed_by_recorded_outcomes() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            tasks.insert(
                "scan".into(),
                task("scan", BountyPhase::Reconnaissance, &[]),
            );
        }
        orchestrator
            .record_task_outcomes(&[("scan".to_string(), Ok("200 OK".to_string()))])
            .await;
        let snapshot = orchestrator.cycle_snapshot().await;
        assert_eq!(snapshot.evidence_items, 1);
        assert_eq!(snapshot.trajectory_steps, 1);
        assert_eq!(snapshot.selected_action.as_deref(), Some("scan"));
        assert_eq!(snapshot.active_hypotheses, Vec::<String>::new());
    }

    fn partial_attempt(task_id: &str, planned: usize, successful: usize) -> TaskCoverage {
        TaskCoverage {
            target: "example.com".to_string(),
            task_id: task_id.to_string(),
            tool: "noop".to_string(),
            resolved_tool: None,
            inputs_planned: planned,
            inputs_attempted: successful,
            successful_calls: successful,
            in_flight_input_index: None,
            failed_input_indices: Vec::new(),
            deferred_input_indices: Vec::new(),
            omitted_observation_lines: 0,
            aggregate_output_truncated: false,
            stop_reason: "test".to_string(),
            input_manifest: "coverage/test.inputs.json".to_string(),
            raw_artifacts: Vec::new(),
            actor: None,
            input_endpoints: Vec::new(),
            finished_at: None,
        }
    }

    /// A task completed despite a partial journal is re-queued whole on
    /// resume: the phase loop re-runs it and the fresh attempt
    /// supersedes the partial journal.
    #[tokio::test]
    async fn retest_requeues_completed_but_partial_tasks() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut scan = task("scan_idor", BountyPhase::Reconnaissance, &[]);
            scan.completed = true;
            scan.result = Some("old".to_string());
            tasks.insert("scan_idor".into(), scan);
        }
        orchestrator
            .record_attempt(partial_attempt("scan_idor", 3, 1))
            .await;
        assert_eq!(
            orchestrator.retest_incomplete_tasks().await,
            vec!["scan_idor".to_string()]
        );
        let tasks = orchestrator.tasks.read().await;
        let scan = &tasks["scan_idor"];
        assert!(!scan.completed);
        assert_eq!(scan.result, None);
        assert_eq!(scan.retry_count, 0);
    }

    /// A partial task is NOT re-queued when a follow-up already covers
    /// it — here the follow-up's `derived_from` finding names the
    /// candidate's class — while an uncovered partial task still is.
    #[tokio::test]
    async fn retest_skips_tasks_covered_by_followups() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.vulnerabilities.write().await.insert(
            "httpx:abc".to_string(),
            "possible idor in /api/users".to_string(),
        );
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut scan_idor = task("scan_idor", BountyPhase::Reconnaissance, &[]);
            scan_idor.completed = true;
            tasks.insert("scan_idor".into(), scan_idor);
            let mut scan_xss = task("scan_xss", BountyPhase::Reconnaissance, &[]);
            scan_xss.completed = true;
            tasks.insert("scan_xss".into(), scan_xss);
            let mut followup = task(
                "followup_authz_cross_actor_httpx_abc",
                BountyPhase::Exploitation,
                &[],
            );
            followup.params = serde_json::json!({"derived_from": "httpx:abc"});
            tasks.insert("followup_authz_cross_actor_httpx_abc".into(), followup);
        }
        orchestrator
            .record_attempt(partial_attempt("scan_idor", 3, 1))
            .await;
        orchestrator
            .record_attempt(partial_attempt("scan_xss", 2, 1))
            .await;
        assert_eq!(
            orchestrator.retest_incomplete_tasks().await,
            vec!["scan_xss".to_string()]
        );
        let tasks = orchestrator.tasks.read().await;
        assert!(tasks["scan_idor"].completed);
        assert!(!tasks["scan_xss"].completed);
    }

    /// Coverage expansion landed only after the evidence gate.
    #[tokio::test]
    async fn coverage_tasks_are_registered() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let ids: Vec<String> = {
            let tasks = orchestrator.tasks.read().await;
            tasks.keys().cloned().collect()
        };
        for expected in [
            "surface_ffuf_params",
            "exploit_ffuf_fuzz",
            "matrix_auth_states",
            "surface_gospider",
        ] {
            assert!(
                ids.iter().any(|id| id == expected),
                "coverage task {expected} should be registered: {ids:?}"
            );
        }
    }

    #[tokio::test]
    async fn stop_reasons_render() {
        assert_eq!(StopReason::SurfaceExhausted.as_str(), "surface_exhausted");
        assert!(StopReason::Blocked.is_terminal());
        assert!(!StopReason::Continue.is_terminal());
    }

    /// The dashboard must never report a surface that was never reached as
    /// "secure". A partial attempt stays incomplete; an unreached endpoint is
    /// a gap. This is the assertion that keeps "untested" distinct from
    /// "clean".
    #[tokio::test]
    async fn coverage_dashboard_distinguishes_untested_from_refuted() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.record_subdomain("a.example.com").await;
        orchestrator.record_subdomain("b.example.com").await;
        {
            let mut tasks = orchestrator.tasks.write().await;
            for id in ["check_headers", "check_cors"] {
                tasks.insert(id.into(), task(id, BountyPhase::AttackSurfaceMapping, &[]));
            }
        }

        // One completed attempt and one partial attempt.
        orchestrator
            .execution_coverage
            .write()
            .await
            .push(TaskCoverage {
                target: "a.example.com".to_string(),
                task_id: "check_headers".to_string(),
                tool: "noop".to_string(),
                resolved_tool: None,
                inputs_planned: 1,
                inputs_attempted: 1,
                successful_calls: 1,
                in_flight_input_index: None,
                failed_input_indices: Vec::new(),
                deferred_input_indices: Vec::new(),
                omitted_observation_lines: 0,
                aggregate_output_truncated: false,
                stop_reason: StopReason::SurfaceExhausted.as_str().to_string(),
                input_manifest: String::new(),
                raw_artifacts: Vec::new(),
                actor: None,
                input_endpoints: Vec::new(),
                finished_at: None,
            });
        orchestrator
            .execution_coverage
            .write()
            .await
            .push(TaskCoverage {
                target: "b.example.com".to_string(),
                task_id: "check_cors".to_string(),
                tool: "noop".to_string(),
                resolved_tool: None,
                inputs_planned: 2,
                inputs_attempted: 1,
                successful_calls: 0,
                in_flight_input_index: Some(0),
                failed_input_indices: Vec::new(),
                deferred_input_indices: Vec::new(),
                omitted_observation_lines: 0,
                aggregate_output_truncated: false,
                stop_reason: "incomplete".to_string(),
                input_manifest: String::new(),
                raw_artifacts: Vec::new(),
                actor: None,
                input_endpoints: Vec::new(),
                finished_at: None,
            });

        let dashboard = orchestrator.coverage_dashboard().await;

        // Two discovered endpoints, one exercised.
        assert_eq!(dashboard.stats.total_endpoints_discovered, 2);
        assert_eq!(dashboard.stats.endpoints_tested, 1);
        assert!(!dashboard.is_exhaustive());
        assert_eq!(dashboard.incomplete_tests.len(), 1);
        assert_eq!(dashboard.incomplete_tests[0].vuln_class, "cors");
        assert_eq!(dashboard.refuted_classes, ["security-headers"]);
        assert_eq!(dashboard.untested_classes, ["cors"]);
    }
    /// Every mapped class in the plan remains untested until a test completes.
    #[tokio::test]
    async fn dashboard_reports_unrun_planned_classes_as_untested() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            for id in ["inventory", "check_headers", "check_cors_a", "check_cors_b"] {
                tasks.insert(id.into(), task(id, BountyPhase::AttackSurfaceMapping, &[]));
            }
        }
        let dashboard = orchestrator.coverage_dashboard().await;
        assert_eq!(dashboard.untested_classes, ["cors", "security-headers"]);
        assert!(dashboard.tested_endpoints.is_empty());
        // The task graph, not the attempt log, defines the universe.
        assert!(!dashboard.is_exhaustive());
    }

    #[tokio::test]
    async fn a_failed_task_is_retried_only_when_the_error_is_transient() {
        for (error, expected) in [
            ("httpx timed out after 60s", true),
            ("connection reset by peer", true),
            (
                "no httpx inputs hydrated — run the prerequisite phase first",
                false,
            ),
            ("tool could not start", false),
            ("prior input 3 has an indeterminate outcome", false),
            ("scope policy denied the target", false),
        ] {
            assert_eq!(retry_is_safe(error), expected, "{error}");
        }
    }

    #[tokio::test]
    async fn typed_errors_decide_retries_without_string_matching() {
        use crate::alphacode_app_core::bugbounty_error::BountyError;
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let task_id = {
            let mut tasks = orchestrator.tasks.write().await;
            let task = tasks
                .values_mut()
                .find(|t| t.replay_safe())
                .expect("a passive task");
            task.max_retries = 2;
            task.id.clone()
        };
        // Typed transient with no transient marker words in its message:
        // the legacy string fallback would refuse this retry.
        let wave = vec![(
            task_id.clone(),
            Err::<String, anyhow::Error>(anyhow::Error::new(BountyError::network_error(
                "fetch",
                "peer went away",
                true,
            ))),
        )];
        assert!(
            orchestrator
                .note_failed_attempts(&wave)
                .await
                .contains_key(&task_id)
        );
        // Typed permanent whose message contains a transient marker:
        // the legacy string fallback would wrongly retry this.
        let wave = vec![(
            task_id.clone(),
            Err::<String, anyhow::Error>(anyhow::Error::new(BountyError::network_error(
                "fetch",
                "connection reset by peer",
                false,
            ))),
        )];
        assert!(
            !orchestrator
                .note_failed_attempts(&wave)
                .await
                .contains_key(&task_id)
        );
    }

    #[test]
    fn scanner_retry_classes_bound_budgets_and_backoff() {
        use crate::alphacode_app_core::bugbounty_error::BountyError;
        // Budgets: declared value bounded globally, tightened per class.
        assert_eq!(ScannerRetryClass::Transient.retry_budget(3), 3);
        assert_eq!(
            ScannerRetryClass::Transient.retry_budget(99),
            MAX_TASK_RETRIES,
            "declared retries are bounded in total"
        );
        assert_eq!(ScannerRetryClass::RateLimited.retry_budget(3), 1);
        assert_eq!(ScannerRetryClass::Timeout.retry_budget(3), 1);
        assert_eq!(ScannerRetryClass::RateLimited.retry_budget(0), 0);

        // Classification: typed first, markers only tighten/fallback.
        let typed_rate = anyhow::Error::new(BountyError::resource_exhausted(
            "target",
            "window spent",
            None,
        ));
        assert_eq!(
            scanner_retry_class(&typed_rate),
            Some(ScannerRetryClass::RateLimited)
        );
        let typed_timeout = anyhow::Error::new(BountyError::tool_timeout("httpx", 300, None));
        assert_eq!(
            scanner_retry_class(&typed_timeout),
            Some(ScannerRetryClass::Timeout)
        );
        assert_eq!(
            scanner_retry_class(&anyhow::anyhow!("scanner got HTTP 429 from target")),
            Some(ScannerRetryClass::RateLimited)
        );
        assert_eq!(
            scanner_retry_class(&anyhow::anyhow!("httpx timed out after 300s")),
            Some(ScannerRetryClass::Timeout)
        );
        assert_eq!(
            scanner_retry_class(&anyhow::anyhow!("connection reset by peer")),
            Some(ScannerRetryClass::Transient)
        );
        // Permanent markers win over rate-limit markers; a typed
        // permanent error never retries on message content.
        assert_eq!(
            scanner_retry_class(&anyhow::anyhow!("scope policy denied (429)")),
            None
        );
        let typed_permanent = anyhow::Error::new(BountyError::network_error(
            "fetch",
            "429 too many requests",
            false,
        ));
        assert_eq!(scanner_retry_class(&typed_permanent), None);

        // Backoff: rate-limit waits longest, grows per attempt,
        // jitter stays within +25%, and every delay is capped.
        let unit = retry_backoff_unit();
        let rate = retry_backoff(ScannerRetryClass::RateLimited, 1, "task-a");
        let transient = retry_backoff(ScannerRetryClass::Transient, 1, "task-a");
        assert!(rate > transient, "rate-limit backoff exceeds transient");
        assert!(rate >= unit * 15 && rate <= unit * 19, "{rate:?}");
        let first = retry_backoff(ScannerRetryClass::Transient, 1, "task-a");
        let second = retry_backoff(ScannerRetryClass::Transient, 2, "task-a");
        let third = retry_backoff(ScannerRetryClass::Transient, 3, "task-a");
        assert!(second > first && third > second, "backoff grows per retry");
        for attempt in 1..=8 {
            assert!(
                retry_backoff(ScannerRetryClass::RateLimited, attempt, "task-a") <= unit * 60,
                "rate-limit delay capped"
            );
            assert!(
                retry_backoff(ScannerRetryClass::Transient, attempt, "task-a") <= unit * 30,
                "transient delay capped"
            );
        }
        // Jitter spreads a wave: not every task waits identically.
        let delays: HashSet<_> = (0..16)
            .map(|i| retry_backoff(ScannerRetryClass::RateLimited, 1, &format!("task-{i}")))
            .collect();
        assert!(delays.len() > 1, "jitter must spread re-entry: {delays:?}");
    }

    /// A rate-limited scanner task retries exactly once (after its
    /// cooldown), however large its declared `max_retries`.
    #[tokio::test]
    async fn a_rate_limited_task_retries_once_not_to_declared_max() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let orchestrator = BugBountyOrchestrator::new("example.com");
        {
            let mut tasks = orchestrator.tasks.write().await;
            let mut limited = task("limited", BountyPhase::Reconnaissance, &[]);
            limited.tool = "subfinder".to_string();
            limited.max_retries = 3;
            tasks.insert("limited".into(), limited);
        }
        let attempts = AtomicU32::new(0);
        let results = orchestrator
            .execute_phase_tasks(BountyPhase::Reconnaissance, |_task: &BountyTask| {
                let attempts = &attempts;
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err::<String, anyhow::Error>(anyhow::anyhow!(
                        "target answered 429 too many requests"
                    ))
                }
            })
            .await;
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "one initial attempt plus the single rate-limit retry"
        );
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_err());
    }

    #[tokio::test]
    async fn a_transient_failure_stays_queued_until_retries_are_exhausted() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        {
            let mut tasks = orchestrator.tasks.write().await;
            for task in tasks.values_mut() {
                task.max_retries = 2;
            }
        }
        let attempts = AtomicU32::new(0);
        let results = orchestrator
            .execute_phase_tasks(BountyPhase::Reconnaissance, |_task: &BountyTask| {
                let attempts = &attempts;
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err::<String, anyhow::Error>(anyhow::anyhow!("connection reset by peer"))
                }
            })
            .await;
        // Four recon tasks, each given one initial attempt plus two retries.
        assert_eq!(attempts.load(Ordering::SeqCst), 12);
        // Only the final result per task is reported, not one per attempt.
        assert_eq!(results.len(), 4);
        assert!(results.iter().all(|(_, r)| r.is_err()));
        // Only the phase that ran has consumed its attempts; every other phase
        // is untouched, so scope the assertion to the executed phase.
        let tasks = orchestrator.tasks.read().await;
        let recon: Vec<&BountyTask> = tasks
            .values()
            .filter(|task| task.phase == BountyPhase::Reconnaissance)
            .collect();
        assert_eq!(recon.len(), 4, "recon phase task count changed");
        assert!(
            recon
                .iter()
                .all(|task| task.retry_count == task.max_retries),
            "every attempted task should have exhausted its declared retries"
        );
        assert!(
            tasks
                .values()
                .filter(|task| task.phase != BountyPhase::Reconnaissance)
                .all(|task| task.retry_count == 0),
            "tasks outside the executed phase must not be charged an attempt"
        );
    }

    /// A successful retry must supersede the partial attempt it replaced.
    ///
    /// `TaskCoverage::is_partial` scans *every* recorded attempt, so keeping the
    /// earlier partial record after a retry succeeds makes `stop_decision`
    /// report `CoverageIncomplete` forever and the dashboard surface a gap that
    /// no longer exists. This drives the production [`record_attempt`], not a
    /// local re-implementation.
    #[tokio::test]
    async fn a_successful_retry_supersedes_the_partial_attempt_it_replaced() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let attempt = |successful: usize, partial: bool| TaskCoverage {
            target: "example.com".to_string(),
            task_id: "recon_subfinder".to_string(),
            tool: "subfinder".to_string(),
            resolved_tool: None,
            inputs_planned: 2,
            inputs_attempted: if partial { 1 } else { 2 },
            successful_calls: successful,
            in_flight_input_index: partial.then_some(1),
            failed_input_indices: Vec::new(),
            deferred_input_indices: Vec::new(),
            omitted_observation_lines: 0,
            aggregate_output_truncated: false,
            stop_reason: if partial { "interrupted" } else { "complete" }.to_string(),
            input_manifest: String::new(),
            raw_artifacts: Vec::new(),
            actor: None,
            input_endpoints: Vec::new(),
            finished_at: None,
        };

        orchestrator.record_attempt(attempt(1, true)).await;
        assert!(
            orchestrator
                .execution_coverage
                .read()
                .await
                .iter()
                .any(TaskCoverage::is_partial),
            "a partial attempt is a real gap before the retry"
        );

        orchestrator.record_attempt(attempt(2, false)).await;
        let attempts = orchestrator.execution_coverage.read().await;
        assert_eq!(attempts.len(), 1, "the retry must replace, not accumulate");
        assert!(
            !attempts.iter().any(TaskCoverage::is_partial),
            "a successful retry leaves no outstanding gap"
        );
        drop(attempts);
        assert_ne!(
            orchestrator.stop_decision(0).await,
            StopReason::CoverageIncomplete,
            "the hunt must not stay stuck in CoverageIncomplete after a clean retry"
        );
    }

    /// A *different* task on the same target must not be superseded: the
    /// replacement is scoped to one task, or a run would keep only its final
    /// task's audit.
    #[tokio::test]
    async fn recording_an_attempt_does_not_discard_other_tasks_audits() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let attempt = |task: &str| TaskCoverage {
            target: "example.com".to_string(),
            task_id: task.to_string(),
            tool: "subfinder".to_string(),
            resolved_tool: None,
            inputs_planned: 1,
            inputs_attempted: 1,
            successful_calls: 1,
            in_flight_input_index: None,
            failed_input_indices: Vec::new(),
            deferred_input_indices: Vec::new(),
            omitted_observation_lines: 0,
            aggregate_output_truncated: false,
            stop_reason: "complete".to_string(),
            input_manifest: String::new(),
            raw_artifacts: Vec::new(),
            actor: None,
            input_endpoints: Vec::new(),
            finished_at: None,
        };
        orchestrator
            .record_attempt(attempt("recon_subfinder"))
            .await;
        orchestrator.record_attempt(attempt("recon_amass")).await;
        assert_eq!(orchestrator.execution_coverage.read().await.len(), 2);
    }

    #[tokio::test]
    async fn adaptive_priorities_promote_evidence_tools_and_demote_failing_tools() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        // Two pending tasks on different tools, same base priority band.
        let (good_id, bad_id) = {
            let tasks = orchestrator.tasks.read().await;
            let mut by_tool: Vec<(String, String, u32)> = tasks
                .values()
                .filter(|t| !t.completed)
                .map(|t| (t.id.clone(), t.tool.clone(), t.priority))
                .collect();
            by_tool.sort();
            // Pick two tasks in the same priority band with different tools.
            let first = by_tool.first().expect("tasks exist").clone();
            let second = by_tool
                .iter()
                .find(|(_, tool, prio)| *tool != first.1 && *prio == first.2)
                .expect("a second tool in the same band")
                .clone();
            (first.0, second.0)
        };
        let (good_tool, bad_tool, base) = {
            let tasks = orchestrator.tasks.read().await;
            (
                tasks[&good_id].tool.clone(),
                tasks[&bad_id].tool.clone(),
                tasks[&good_id].priority,
            )
        };
        let _ = good_tool;
        let _ = bad_tool;
        // Feed two successful, evidence-producing outcomes for good_id's
        // tool and two failures for bad_id's tool — via synthetic results
        // keyed to OTHER completed tasks of those tools is complex; instead
        // record outcomes directly against the two pending tasks' ids by
        // marking them as result carriers is wrong (they are pending), so
        // use dedicated completed carrier tasks sharing the tools.
        let mk = |id: &str, tool: &str| BountyTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            tool: tool.to_string(),
            params: serde_json::json!({}),
            phase: BountyPhase::Reconnaissance,
            completed: true,
            result: None,
            dependencies: Vec::new(),
            priority: 99,
            estimated_duration: 10,
            retry_count: 0,
            max_retries: 0,
        };
        {
            let mut tasks = orchestrator.tasks.write().await;
            let gt = tasks[&good_id].tool.clone();
            let bt = tasks[&bad_id].tool.clone();
            tasks.insert("carrier_good_1".into(), mk("carrier_good_1", &gt));
            tasks.insert("carrier_good_2".into(), mk("carrier_good_2", &gt));
            tasks.insert("carrier_bad_1".into(), mk("carrier_bad_1", &bt));
            tasks.insert("carrier_bad_2".into(), mk("carrier_bad_2", &bt));
        }
        orchestrator
            .record_task_outcomes(&[
                ("carrier_good_1".into(), Ok("hosts found".to_string())),
                ("carrier_good_2".into(), Ok("more hosts".to_string())),
                ("carrier_bad_1".into(), Err(anyhow::anyhow!("tool missing"))),
                ("carrier_bad_2".into(), Err(anyhow::anyhow!("tool missing"))),
            ])
            .await;
        orchestrator.adapt_pending_priorities().await;
        let tasks = orchestrator.tasks.read().await;
        assert!(
            tasks[&good_id].priority < base,
            "evidence-producing tool promoted: {} !< {base}",
            tasks[&good_id].priority
        );
        assert!(
            tasks[&bad_id].priority > base,
            "failing tool demoted: {} !> {base}",
            tasks[&bad_id].priority
        );
        // Idempotent: a second adaptation recomputes from base, no drift.
        drop(tasks);
        orchestrator.adapt_pending_priorities().await;
        let tasks = orchestrator.tasks.read().await;
        assert_eq!(tasks[&good_id].priority, base - 2);
        assert_eq!(tasks[&bad_id].priority, base + 2);
    }

    #[tokio::test]
    async fn verification_verdicts_feed_learning_stats() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        // A proof with no observed exchanges cannot verify: the gate is
        // fail-closed, and the failed verdict still counts as an outcome.
        let proof = crate::alphacode_security_core::ProofObject::new("f1");
        let verdict = orchestrator.record_verified_finding("f1", proof).await;
        assert!(!verdict.verified);
        assert_eq!(orchestrator.verified_finding_count().await, 0);
        let snapshot = orchestrator.tool_outcomes_snapshot().await;
        let stats = snapshot.get("proof_verification").expect("stats recorded");
        assert_eq!(stats.verification_attempts, 1);
        assert_eq!(stats.verification_successes, 0);
        assert_eq!(stats.executions, 0);
    }

    #[tokio::test]
    async fn followup_tasks_are_generated_from_findings_once() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        orchestrator
            .record_vulnerability("idor_orders", "IDOR in order details")
            .await;
        let created = orchestrator.plan_followup_tasks().await;
        // The rule table may emit more than one sibling sweep for a finding whose
        // text matches several mechanisms; the object-level rule is the one this
        // asserts, and it must be present with its peer-actor auth matrix.
        assert!(!created.is_empty(), "an IDOR finding must escalate");
        let task = created
            .iter()
            .find(|t| t.tool == "httpx")
            .expect("the cross-actor authz retest is the object-level escalation");
        assert_eq!(task.phase, BountyPhase::Exploitation);
        assert_eq!(task.params["actor"], "peer");
        assert_eq!(task.params["auth_matrix"], true);
        // Every generated follow-up names the finding it came from.
        assert!(
            created
                .iter()
                .all(|t| t.params["derived_from"] == "idor_orders"),
            "each follow-up must carry lineage to the finding that spawned it"
        );
        // Idempotent: planning again creates nothing new.
        assert!(orchestrator.plan_followup_tasks().await.is_empty());
        // Hardening/noise findings never escalate: a TLS posture note is not a
        // lead, and generating sweeps from it would spend hunt budget on noise.
        let orch2 = BugBountyOrchestrator::new("example.com");
        orch2.initialize().await.unwrap();
        orch2
            .record_vulnerability("tls_old", "TLS 1.0 enabled")
            .await;
        assert!(orch2.plan_followup_tasks().await.is_empty());
    }

    #[tokio::test]
    async fn completing_a_task_clears_its_retry_debt() {
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        {
            let mut tasks = orchestrator.tasks.write().await;
            let task = tasks.get_mut("recon_subfinder").unwrap();
            task.retry_count = task.max_retries;
        }
        orchestrator
            .complete_task("recon_subfinder", "a.example.com".to_string())
            .await
            .unwrap();
        let tasks = orchestrator.tasks.read().await;
        let task = tasks.get("recon_subfinder").unwrap();
        assert!(task.completed);
        assert_eq!(
            task.retry_count, 0,
            "a completed task has no outstanding retry debt"
        );
    }

    #[tokio::test]
    async fn a_permanent_failure_is_not_retried() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let orchestrator = BugBountyOrchestrator::new("example.com");
        orchestrator.initialize().await.unwrap();
        let attempts = AtomicU32::new(0);
        let results = orchestrator
            .execute_phase_tasks(BountyPhase::Reconnaissance, |_task: &BountyTask| {
                let attempts = &attempts;
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err::<String, anyhow::Error>(anyhow::anyhow!(
                        "no dnsx inputs hydrated — run the prerequisite phase first"
                    ))
                }
            })
            .await;
        let recon_tasks = orchestrator
            .tasks
            .read()
            .await
            .values()
            .filter(|t| t.phase == BountyPhase::Reconnaissance)
            .count();
        assert_eq!(attempts.load(Ordering::SeqCst) as usize, recon_tasks);
        assert_eq!(results.len(), recon_tasks);
    }

    #[tokio::test]
    async fn unresolved_investigation_prevents_claiming_surface_exhaustion() {
        let orchestrator = BugBountyOrchestrator::new("lab.example");
        orchestrator
            .ingest_tool_output(
                "nuclei",
                "[medium] https://lab.example/api/object vulnerability",
            )
            .await;
        assert_eq!(
            orchestrator.stop_decision(0).await,
            StopReason::CoverageIncomplete
        );
        assert_eq!(
            orchestrator.stop_decision(100).await,
            StopReason::CoverageIncomplete
        );
        assert_eq!(orchestrator.verified_finding_count().await, 0);
    }
}

#[path = "bugbounty_orchestrator/adaptive_hunt.rs"]
mod adaptive_hunt;
