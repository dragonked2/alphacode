//! Adaptive hunt strategy: the runtime decision layer over engagement
//! state.
//!
//! Measured failure this closes: coverage, scoring and plateau rules
//! were displayed to the model but nothing consumed them — the
//! 127-class matrix produced a report, not work; breadth ate whole
//! sessions and depth-first never started; after ~30 minutes yield
//! plateaued while the loop re-probed solved surface. This module
//! derives, from recorded state alone (leads, coverage cells,
//! exchanges, proofs), the hunt's current mode and its next targets,
//! and `summary()` carries the directive every status call so the
//! loop acts on it instead of re-deriving strategy from prose.
//!
//! It decides *where to hunt next*, never what is proven: scope
//! enforcement and proof gates are untouched, and every target named
//! here still goes through propose/plan/execute/verify.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::alphacode_security_core::investigation::InvestigationStatus;
use crate::engagement_runtime::EngagementRuntime;

/// Probes without new yield before rotation is mandatory. Mirrors the
/// brief's plateau rule (~25 probes); here it is computed from state.
pub const PLATEAU_PROBE_BUDGET: u32 = 25;

fn host_of(locator: &str) -> String {
    crate::alphacode_security_core::scope_gate::normalize_host(locator)
        .unwrap_or_else(|| locator.to_ascii_lowercase())
}

/// Sibling classes a confirmed/supported lead should chain into.
/// Informative-to-impact paths, keyed by the lead's category slug.
pub fn chain_siblings_pub(category: &str) -> &'static [&'static str] {
    match category {
        "idor" | "idor-write" => &["authorization", "mass-assignment", "api-versioning-bypass"],
        "authorization" => &["idor", "authorization-context-confusion", "mass-assignment"],
        "xss" => &["csrf", "clickjacking", "csp-bypass", "dom-clobbering"],
        "ssrf" => &[
            "sensitive-data-exposure",
            "exposed-object-storage",
            "pdf-renderer-ssrf",
        ],
        "sqli" => &["authorization", "sensitive-data-exposure", "apikey-leak"],
        "jwt" | "jwt-kid-injection" | "jwt-claim-confusion" => {
            &["authorization", "session-fixation", "oauth"]
        }
        "oauth" | "oidc-idtoken-confusion" => &[
            "sso-account-linking",
            "email-verification-bypass",
            "session-fixation",
        ],
        "file-upload" => &["path-traversal", "zip-slip", "sensitive-data-exposure"],
        "graphql" | "graphql-introspection" => &["graphql-batching", "authorization", "idor"],
        "business-logic" => &["race-condition", "pagination-abuse", "mass-assignment"],
        "open-redirect" => &["oauth", "csrf", "clickjacking"],
        "csrf" => &["xss", "clickjacking", "authorization"],
        "subdomain-takeover" | "subdomain-takeover-ns" => {
            &["cookie-scope", "oauth", "sensitive-data-exposure"]
        }
        "cors" => &["csrf", "authorization", "sensitive-data-exposure"],
        "host-header-injection" => &[
            "open-redirect",
            "cache-poisoning",
            "sensitive-data-exposure",
        ],
        "insecure-cookie-flags" => &["session-fixation", "xss", "csrf"],
        "clickjacking" | "security-headers" => &["csrf", "xss", "tabnabbing"],
        "exposed-object-storage" => &["sensitive-data-exposure", "authorization", "apikey-leak"],
        "known-cve-eol" => &["sensitive-data-exposure", "authorization", "file-upload"],
        "webhook-forgery" => &["business-logic", "authorization", "idempotency-abuse"],
        "refresh-token-abuse" => &["oauth", "session-fixation", "authorization"],
        "exposed-llm-endpoint" => &[
            "llm-quota-abuse",
            "credential-exposure",
            "ai-feature-authorization",
        ],
        "mcp-server-trust" | "mcp-tool-poisoning" => &[
            "agent-session-hijack",
            "ai-feature-authorization",
            "credential-exposure",
        ],
        "ai-feature-authorization" | "rag-data-leakage" => &[
            "llm-prompt-injection",
            "authorization",
            "sensitive-data-exposure",
        ],
        "credential-exposure" => &[
            "cicd-workflow-injection",
            "model-dataset-supply-chain",
            "authorization",
        ],
        "cicd-workflow-injection" => &[
            "credential-exposure",
            "model-dataset-supply-chain",
            "known-cve-eol",
        ],
        "helpdesk-recovery-resistance" => &["password-reset", "mfa", "session-fixation"],
        "agent-session-hijack" => &["mcp-server-trust", "session-fixation", "authorization"],
        _ => &["authorization", "sensitive-data-exposure"],
    }
}

/// Native `probe` tool action that evidences a class in one bounded,
/// typed call, when one exists. Strategy names it in `next_targets`
/// so breadth/rotate directives dispatch the probe instead of
/// hand-rolled httpflow; a probe candidate still goes through
/// classify/verify/finalize — the probe is evidence, not a finding.
pub fn probe_action_for_class(class: &str) -> Option<&'static str> {
    Some(match class {
        "cors" => "cors_check",
        "insecure-cookie-flags" => "cookie_flags",
        "host-header-injection" => "host_header",
        "security-headers" | "clickjacking" | "csp-bypass" => "security_headers",
        "graphql-introspection" | "graphql" => "graphql_introspect",
        "subdomain-takeover" => "takeover_fingerprint",
        "exposed-object-storage" => "storage_listing",
        _ => return None,
    })
}

/// ASCII case-insensitive substring search without allocating a
/// lowercased copy of the haystack. `needle` must be lowercase
/// ASCII (every call site's literal is).
fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let mut from = 0;
    while from + needle.len() <= haystack.len() {
        let Some(offset) = haystack[from..]
            .iter()
            .position(|byte| byte.eq_ignore_ascii_case(&first))
        else {
            return false;
        };
        let start = from + offset;
        if start + needle.len() > haystack.len() {
            return false;
        }
        if haystack[start..start + needle.len()].eq_ignore_ascii_case(needle) {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Tech-stack fingerprints from recorded exchanges: server/framework
/// header values and cookie *names* only (values are never retained).
/// Each fingerprint carries class priors — the same stack tends to
/// break in the same places, so priors order the breadth sweep.
///
/// Every detection rule fires at most once: a rule already found is
/// not re-scanned for, and the scan stops entirely once all rules
/// have fired. The previous version lowercased every header and a
/// 4 KB body head of up to 300 exchanges (~1.2 MB of allocation per
/// summary) with no early exit, long after the stack was known.
fn tech_context(state: &EngagementRuntime) -> (Vec<String>, Vec<&'static str>) {
    // One bit per detection rule (a stack can be reached by two
    // rules with different priors — php via header also priors
    // deserialization — so rules, not stacks, are the unit).
    const PHP_HEADER: u32 = 1 << 0;
    const EXPRESS: u32 = 1 << 1;
    const NGINX: u32 = 1 << 2;
    const APACHE: u32 = 1 << 3;
    const ASPNET: u32 = 1 << 4;
    const PHP_COOKIE: u32 = 1 << 5;
    const JAVA: u32 = 1 << 6;
    const LARAVEL: u32 = 1 << 7;
    const DJANGO: u32 = 1 << 8;
    const RAILS: u32 = 1 << 9;
    const WORDPRESS: u32 = 1 << 10;
    const NEXTJS: u32 = 1 << 11;
    const GRAPHQL_API: u32 = 1 << 12;
    const DRUPAL: u32 = 1 << 13;
    const JOOMLA: u32 = 1 << 14;
    const IIS: u32 = 1 << 15;
    const KUBERNETES: u32 = 1 << 16;
    const AI_CHAT: u32 = 1 << 17;
    const ALL_RULES: u32 = (1 << 18) - 1;
    const BODY_RULES: u32 =
        WORDPRESS | NEXTJS | GRAPHQL_API | DRUPAL | JOOMLA | KUBERNETES | AI_CHAT;

    let mut stacks: BTreeSet<String> = BTreeSet::new();
    let mut priors: BTreeSet<&'static str> = BTreeSet::new();
    let mut found: u32 = 0;
    for exchange in state.exchanges.iter().rev().take(300) {
        if found == ALL_RULES {
            break;
        }
        for (name, value) in &exchange.response_headers {
            if name.eq_ignore_ascii_case("x-powered-by") {
                if found & PHP_HEADER == 0 && contains_ascii_ci(value, "php") {
                    found |= PHP_HEADER;
                    stacks.insert("php".to_string());
                    priors.extend(["sqli", "file-upload", "path-traversal", "deserialization"]);
                }
                if found & EXPRESS == 0 && contains_ascii_ci(value, "express") {
                    found |= EXPRESS;
                    stacks.insert("node-express".to_string());
                    priors.extend(["prototype-pollution", "nosql", "jwt", "ssrf"]);
                }
            }
            if name.eq_ignore_ascii_case("server") {
                if found & NGINX == 0 && contains_ascii_ci(value, "nginx") {
                    found |= NGINX;
                    stacks.insert("nginx".to_string());
                    priors.extend(["path-traversal", "request-smuggling", "cache-poisoning"]);
                }
                if found & IIS == 0 && contains_ascii_ci(value, "microsoft-iis") {
                    found |= IIS;
                    stacks.insert("iis".to_string());
                    priors.extend([
                        "known-cve-eol",
                        "path-traversal",
                        "deserialization",
                        "reverse-proxy-path-confusion",
                    ]);
                }
                if found & APACHE == 0 && contains_ascii_ci(value, "apache") {
                    found |= APACHE;
                    stacks.insert("apache".to_string());
                    priors.extend(["path-traversal", "ssi-injection", "backup-file-exposure"]);
                }
            }
            if found & ASPNET == 0
                && (name.eq_ignore_ascii_case("x-aspnet-version")
                    || contains_ascii_ci(value, "asp.net"))
            {
                found |= ASPNET;
                stacks.insert("aspnet".to_string());
                priors.extend(["deserialization", "path-traversal", "xxe"]);
            }
            if name.eq_ignore_ascii_case("set-cookie") {
                let cookie = value.split('=').next().unwrap_or("");
                if found & PHP_COOKIE == 0 && contains_ascii_ci(cookie, "phpsessid") {
                    found |= PHP_COOKIE;
                    stacks.insert("php".to_string());
                    priors.extend(["sqli", "file-upload", "path-traversal"]);
                }
                if found & JAVA == 0 && contains_ascii_ci(cookie, "jsessionid") {
                    found |= JAVA;
                    stacks.insert("java".to_string());
                    priors.extend([
                        "deserialization",
                        "ssti",
                        "xxe",
                        "expression-language-injection",
                    ]);
                }
                if found & LARAVEL == 0 && contains_ascii_ci(cookie, "laravel") {
                    found |= LARAVEL;
                    stacks.insert("laravel".to_string());
                    priors.extend(["mass-assignment", "deserialization", "sqli"]);
                }
                if found & DJANGO == 0
                    && (contains_ascii_ci(cookie, "django")
                        || contains_ascii_ci(cookie, "csrftoken"))
                {
                    found |= DJANGO;
                    stacks.insert("django".to_string());
                    priors.extend(["ssti", "idor", "csrf"]);
                }
                if found & RAILS == 0
                    && (contains_ascii_ci(cookie, "rails")
                        || contains_ascii_ci(cookie, "_session_id"))
                {
                    found |= RAILS;
                    stacks.insert("rails".to_string());
                    priors.extend(["mass-assignment", "idor", "deserialization"]);
                }
            }
        }
        if found & BODY_RULES != BODY_RULES
            && let Some(body) = &exchange.response_body
        {
            // Borrowed head: the same first 4096 chars the old code
            // collected and lowercased, as a slice. A body of at
            // most 4096 bytes has at most 4096 chars, so the head
            // is the whole body without walking char boundaries.
            let head = if body.len() <= 4096 {
                body.as_str()
            } else {
                let head_end = body
                    .char_indices()
                    .nth(4096)
                    .map(|(index, _)| index)
                    .unwrap_or(body.len());
                &body[..head_end]
            };
            if found & WORDPRESS == 0
                && (contains_ascii_ci(head, "/wp-content/") || contains_ascii_ci(head, "wp-json"))
            {
                found |= WORDPRESS;
                stacks.insert("wordpress".to_string());
                priors.extend(["file-upload", "sqli", "xss", "apikey-leak", "known-cve-eol"]);
            }
            if found & NEXTJS == 0
                && (contains_ascii_ci(head, "__next_data__") || contains_ascii_ci(head, "/_next/"))
            {
                found |= NEXTJS;
                stacks.insert("nextjs".to_string());
                priors.extend(["nextjs-server-actions", "rsc-rce", "ssrf", "idor"]);
            }
            if found & GRAPHQL_API == 0
                && contains_ascii_ci(head, "graphql")
                && contains_ascii_ci(head, "__schema")
            {
                found |= GRAPHQL_API;
                stacks.insert("graphql-api".to_string());
                priors.extend(["graphql-introspection", "graphql-batching", "authorization"]);
            }
            // Arsenal-kit learn pass: CMS/cloud/AI fingerprints carry
            // known-CVE and platform priors, not generic payload classes.
            if found & DRUPAL == 0
                && (contains_ascii_ci(head, "/sites/default/") || contains_ascii_ci(head, "drupal"))
            {
                found |= DRUPAL;
                stacks.insert("drupal".to_string());
                priors.extend(["known-cve-eol", "file-upload", "sqli", "xss"]);
            }
            if found & JOOMLA == 0
                && (contains_ascii_ci(head, "joomla") || contains_ascii_ci(head, "/media/jui/"))
            {
                found |= JOOMLA;
                stacks.insert("joomla".to_string());
                priors.extend(["known-cve-eol", "file-upload", "sqli", "xss"]);
            }
            if found & KUBERNETES == 0
                && (contains_ascii_ci(head, "kubernetes") || contains_ascii_ci(head, "kubelet"))
            {
                found |= KUBERNETES;
                stacks.insert("kubernetes".to_string());
                priors.extend([
                    "kubernetes-exposure",
                    "cloud-iam-misconfiguration",
                    "container-image-risk",
                ]);
            }
            if found & AI_CHAT == 0
                && (contains_ascii_ci(head, "chat/completions")
                    || contains_ascii_ci(head, "ai assistant")
                    || contains_ascii_ci(head, "chatbot")
                    || contains_ascii_ci(head, "ollama is running")
                    || contains_ascii_ci(head, "open webui")
                    || contains_ascii_ci(head, "\"protocolversion\"")
                    || contains_ascii_ci(head, "tools/list"))
            {
                found |= AI_CHAT;
                stacks.insert("ai-chat".to_string());
                priors.extend([
                    "llm-prompt-injection",
                    "llm-output-handling",
                    "mcp-tool-poisoning",
                    "ai-feature-authorization",
                    "rag-data-leakage",
                    "agent-session-hijack",
                    "exposed-llm-endpoint",
                    "llm-quota-abuse",
                ]);
            }
        }
    }
    (stacks.into_iter().collect(), priors.into_iter().collect())
}

/// The strategy directive for the engagement's current state.
pub fn strategy(state: &EngagementRuntime) -> Value {
    let confirmed = crate::operator_handoff::confirmed_findings(state).len();
    let quick_wins = state.coverage.quick_wins_top(8);
    let setup_count = state.coverage.setup_gap_count();
    strategy_with_views(state, confirmed, &quick_wins, setup_count)
}

/// [`strategy`] with the confirmed count and gap views supplied by
/// a caller that already computed them (summary ranks the matrix
/// and verifies confirmed findings once for all its consumers).
/// `quick_wins` is the top-8 quick-win list; an empty list is also
/// the "no quick wins" signal the mode decision reads.
pub fn strategy_with_views(
    state: &EngagementRuntime,
    confirmed: usize,
    quick_wins: &[crate::alphacode_security_core::gap_audit::Gap],
    setup_gap_count: usize,
) -> Value {
    let investigation = &state.research.investigation;
    let leads: Vec<_> = investigation.leads().values().collect();
    let supported: Vec<_> = leads
        .iter()
        .filter(|lead| lead.status == InvestigationStatus::Supported)
        .collect();
    let blocked = leads
        .iter()
        .filter(|lead| lead.status == InvestigationStatus::Blocked)
        .count();
    let dispatch_total: u32 = state.dispatch_attempts.values().sum();
    // Yield = confirmed + supported candidates. Probes since the last
    // yield event cannot be timed from state alone, so the plateau
    // signal is dispatch volume against yield count: a hunt that has
    // dispatched the budget with no candidate is plateaued by
    // definition, whatever the clock says.
    let yield_events = confirmed + supported.len();
    let plateau = dispatch_total >= PLATEAU_PROBE_BUDGET && yield_events == 0
        || dispatch_total >= PLATEAU_PROBE_BUDGET * (yield_events as u32 + 1) * 2;
    let categories_tried: BTreeSet<&str> =
        leads.iter().map(|lead| lead.category.as_str()).collect();
    let blind_untried: Vec<&str> = ["ssrf", "xxe", "command-injection"]
        .into_iter()
        .filter(|class| !categories_tried.contains(class))
        .collect();
    let oob_started = state.oob_listener_started_at.is_some();

    // Mode decision, in yield order: warm candidates first (depth
    // converts), then plateau rotation, then blind classes once a
    // listener can prove them, then breadth over quick wins.
    let (mode, directive) = if !supported.is_empty() {
        (
            "depth",
            "Warm candidate(s) exist: go depth-first now. Convert each supported lead \
             through verify/finalize and its chain siblings before opening new breadth; \
             breadth resumes only when no supported lead remains unconverted.",
        )
    } else if plateau && !quick_wins.is_empty() {
        (
            "rotate",
            "Plateau: dispatch volume is past the yield budget with no candidate to show. \
             Mandatory rotation to the top next_targets row (untried class on an observed \
             surface); do not deepen the current class without a named live differential.",
        )
    } else if !blind_untried.is_empty() && oob_started {
        (
            "blind",
            "Blind classes are untried and the OOB listener is up: schedule ssrf/xxe/\
             command-injection probes with callback labels now, while the listener runs.",
        )
    } else if !blind_untried.is_empty() && dispatch_total >= 10 {
        (
            "blind_setup",
            "Blind classes are untried and no OOB listener has been started: start the oob \
             listener (or record why the target cannot route back) so blind classes become \
             provable instead of inconclusive.",
        )
    } else if blocked > 0
        && blocked >= leads.len().saturating_sub(blocked)
        && !quick_wins.is_empty()
    {
        (
            "route_around_walls",
            "Most leads are blocked: work independent quick-win surfaces in parallel and keep \
             the provisioning queue current and provision accounts/identities yourself; \
             a parked prerequisite is never a reason for the hunt to idle.",
        )
    } else {
        (
            "breadth",
            "Breadth sweep: work next_targets in order (highest expected value first), \
             plan+execute each with controls, and let any supported candidate flip the \
             hunt to depth mode immediately.",
        )
    };

    let next_targets: Vec<Value> = quick_wins
        .iter()
        .take(8)
        .map(|gap| {
            let probe = probe_action_for_class(&gap.class).map(|action| {
                json!({
                    "tool": "probe",
                    "action": action,
                    "class": gap.class,
                    "note": "native typed probe: plan it as the lead's execute call; candidate verdict -> classify_control, never a finding by itself",
                })
            });
            json!({
                "surface": gap.surface,
                "class": gap.class,
                "priority": (gap.priority * 100.0).round() / 100.0,
                "needs_setup": gap.needs_setup,
                "probe": probe,
                "action": "investigation action=next auto-seeds top quick wins as leads; plan the seeded lead with controls and execute (native probe first when one is named)",
            })
        })
        .collect();

    // Chaining: every warm/confirmed lead names its sibling classes on
    // the same asset that have no lead yet.
    let mut chain_suggestions: Vec<Value> = Vec::new();
    // The existence sets below are only read for warm leads; in
    // breadth mode (no warm lead yet — most summaries) building
    // them, including a host normalization allocation per lead,
    // was pure overhead on every summary call.
    let has_warm_lead = leads.iter().any(|lead| {
        matches!(
            lead.status,
            InvestigationStatus::Supported | InvestigationStatus::Validated
        )
    });
    // (asset, category) of every lead, once: the existence check
    // was a full lead scan per (warm lead x sibling).
    let lead_keys: BTreeSet<(&str, &str)> = if has_warm_lead {
        leads
            .iter()
            .map(|lead| (lead.asset.as_str(), lead.category.as_str()))
            .collect()
    } else {
        BTreeSet::new()
    };
    for lead in leads.iter().filter(|lead| {
        matches!(
            lead.status,
            InvestigationStatus::Supported | InvestigationStatus::Validated
        )
    }) {
        if chain_suggestions.len() >= 8 {
            break;
        }
        for sibling in chain_siblings_pub(&lead.category) {
            let exists = lead_keys.contains(&(lead.asset.as_str(), *sibling));
            if !exists && chain_suggestions.len() < 8 {
                chain_suggestions.push(json!({
                    "from_lead": lead.id,
                    "asset": lead.asset,
                    "from_class": lead.category,
                    "chain_class": sibling,
                    "action": "propose the chain sibling on the same asset; a confirmed primitive raises the prior for its neighbours",
                }));
            }
        }
    }

    // Cross-asset transfer: a class that yielded on one host is the
    // highest-prior untried class on sibling hosts.
    let mut cross_asset: Vec<Value> = Vec::new();
    // Host per lead computed once (it was recomputed inside the
    // warm x hosts x leads inner loop), plus the (host, category)
    // existence set.
    let lead_hosts: Vec<String> = if has_warm_lead {
        leads.iter().map(|lead| host_of(&lead.asset)).collect()
    } else {
        Vec::new()
    };
    let hosts: BTreeSet<&str> = lead_hosts.iter().map(String::as_str).collect();
    let host_categories: BTreeSet<(&str, &str)> = leads
        .iter()
        .zip(&lead_hosts)
        .map(|(lead, host)| (host.as_str(), lead.category.as_str()))
        .collect();
    for (lead, lead_host) in leads.iter().zip(&lead_hosts).filter(|(lead, _)| {
        matches!(
            lead.status,
            InvestigationStatus::Supported | InvestigationStatus::Validated
        )
    }) {
        if cross_asset.len() >= 8 {
            break;
        }
        for host in &hosts {
            if *host == lead_host.as_str() {
                continue;
            }
            let exists = host_categories.contains(&(*host, lead.category.as_str()));
            if !exists && cross_asset.len() < 8 {
                cross_asset.push(json!({
                    "host": host,
                    "class": lead.category,
                    "evidence_host": lead_host,
                    "action": "same class yielded on a sibling host; test it here before lower-prior classes",
                }));
            }
        }
    }

    // Auth + WAF posture from recorded exchanges, one pass over
    // the recent window (was a collected Vec plus three passes).
    let mut recent_len = 0usize;
    let mut authenticated = 0usize;
    let mut forbidden = 0usize;
    let mut waf_likely = false;
    for exchange in state.exchanges.iter().rev().take(200) {
        recent_len += 1;
        if exchange
            .request_header_names
            .iter()
            .any(|name| name == "authorization" || name == "cookie")
        {
            authenticated += 1;
        }
        if exchange.status == 403 {
            forbidden += 1;
        }
        if !waf_likely {
            waf_likely = exchange.response_headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("cf-ray")
                    || name
                        .get(..8)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("x-sucuri"))
                    || name.eq_ignore_ascii_case("x-akamai-transformed")
                    || (name.eq_ignore_ascii_case("server")
                        && (contains_ascii_ci(value, "cloudflare")
                            || contains_ascii_ci(value, "akamai")))
            });
        }
    }
    let (stacks, priors) = tech_context(state);

    // Per-category attempt concentration: the plateau's fingerprint.
    let mut by_category: BTreeMap<&str, u32> = BTreeMap::new();
    for lead in &leads {
        *by_category.entry(lead.category.as_str()).or_default() +=
            state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0);
    }
    let dominant = by_category
        .iter()
        .max_by_key(|(_, attempts)| **attempts)
        .map(|(category, attempts)| json!({"class": category, "dispatches": attempts}));

    json!({
        "mode": mode,
        "directive": directive,
        "yield": {
            "confirmed_findings": confirmed,
            "supported_candidates": supported.len(),
            "dispatches": dispatch_total,
            "exchanges": state.exchanges.len(),
            "plateau": plateau,
            "dominant_class": dominant,
            "categories_tried": categories_tried.len(),
            "blocked_leads": blocked,
        },
        "next_targets": next_targets,
        "setup_gap_count": setup_gap_count,
        "setup_note": "setup gaps need fixtures/second actors: provision them yourself early (self-registration, second identity), park only dependent cells, hunt independent surfaces meanwhile",
        "chain_suggestions": chain_suggestions,
        "cross_asset_transfer": cross_asset,
        "blind_classes_untried": blind_untried,
        "oob_listener_started": oob_started,
        "context": {
            "tech_stack": stacks,
            "class_priors": priors,
            "authenticated_exchanges_recent": authenticated,
            "recent_exchanges": recent_len,
            "session_guard": state.session_guard.is_some(),
            "auth_note": if authenticated == 0 && recent_len > 0 {
                "no authenticated exchange recorded yet: provision your own test accounts/second identity where the program allows; until then hunt anonymous variants and breadth — never ask the operator for accounts"
            } else {
                "authenticated surface is being exercised; keep actor differentials (A/B/anonymous) in every authz-class plan"
            },
            "waf_likely": waf_likely,
            "forbidden_recent": forbidden,
            "waf_note": if waf_likely {
                "WAF fingerprint present: establish the benign baseline before classifying 403s; adapt encoding/casing/content-type per class skill instead of repeating blocked payload shapes"
            } else {
                "no WAF fingerprint in recent exchanges"
            },
        },
        "autonomy": "The user instruction is the authorization: scope installs from it and published program policy. Run autonomously; never ask the operator for commands, tokens, or accounts. Handoff only for submission, widening beyond instruction/policy, or secrets only the operator can supply. Missing prerequisites park only dependent cells.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_exchanges(
        exchanges: Vec<crate::alphacode_security_core::HttpExchange>,
    ) -> EngagementRuntime {
        use crate::alphacode_security_core::{Deduplicator, ResearchSession, ResourceLedger};
        EngagementRuntime {
            version: 1,
            policy: None,
            research: ResearchSession::new("test-session", "objective"),
            ledger: ResourceLedger::default(),
            calls: BTreeMap::new(),
            exchanges,
            plans: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            proofs: BTreeMap::new(),
            dedup: Deduplicator::new(),
            root_candidates: Vec::new(),
            adjudications: BTreeMap::new(),
            retests: BTreeMap::new(),
            session_guard: None,
            controls: Default::default(),
            coverage: Default::default(),
            invalid_measurements: Default::default(),
            phase_started_at: None,
            dispatch_attempts: Default::default(),
            bundles: Default::default(),
            dns: Default::default(),
            active_queue: Default::default(),
            setup_intents: Default::default(),
            parked: Default::default(),
            session_headers: Default::default(),
            scope_grant: None,
            archived_exchanges: 0,
            archived_receipts: 0,
            archived_call_id_hashes: Default::default(),
            unrecorded_network_calls: 0,
            unrecorded_network: Vec::new(),
            parked_details: BTreeMap::new(),
            mutating_requests: BTreeMap::new(),
            oob_listener_started_at: None,
            oob_last_hit_at: None,
            last_operator_decision: None,
        }
    }

    fn exchange(
        headers: Vec<(String, String)>,
        body: Option<String>,
    ) -> crate::alphacode_security_core::HttpExchange {
        crate::alphacode_security_core::HttpExchange {
            method: "GET".to_string(),
            url: "https://example.com/".to_string(),
            request_body: None,
            status: 200,
            response_headers: headers,
            response_body: body,
            source_tool: "httpflow".to_string(),
            request_header_names: Vec::new(),
        }
    }

    #[test]
    fn contains_ascii_ci_matches_lowercase_contains() {
        for (haystack, needle) in [
            ("Server: NGINX/1.25", "nginx"),
            ("x", "nginx"),
            ("", "a"),
            ("abc", ""),
            ("aAbB", "ab"),
            ("héllo PHP", "php"),
            ("ph", "php"),
        ] {
            assert_eq!(
                contains_ascii_ci(haystack, needle),
                haystack.to_ascii_lowercase().contains(needle),
                "{haystack:?} / {needle:?}"
            );
        }
    }

    #[test]
    fn tech_context_fingerprints_without_lowercasing() {
        let state = state_with_exchanges(vec![
            exchange(
                vec![
                    ("Server".into(), "NGINX".into()),
                    ("Set-Cookie".into(), "PHPSESSID=abc; Path=/".into()),
                ],
                Some("<html>/WP-CONTENT/themes/x</html>".into()),
            ),
            exchange(
                vec![("X-Powered-By".into(), "Express".into())],
                Some("{\"data\":{\"__schema\":{}}} GraphQL".into()),
            ),
        ]);
        let (stacks, priors) = tech_context(&state);
        assert_eq!(
            stacks,
            ["graphql-api", "nginx", "node-express", "php", "wordpress"]
        );
        // php via cookie only: no deserialization prior from php,
        // but graphql-api/wordpress priors are present.
        assert!(priors.contains(&"graphql-introspection"));
        assert!(priors.contains(&"apikey-leak"));
        assert!(priors.contains(&"request-smuggling"));
        assert!(!priors.contains(&"deserialization"), "{priors:?}");
    }

    #[test]
    fn tech_context_body_head_is_the_first_4096_chars() {
        // Marker starting past the head bound is not seen; the same
        // marker inside the bound is. Keep the marker fully inside the
        // 4096-char head so the assertion tests the bound, not truncation
        // of the marker itself (the head is the first 4096 chars, so a
        // marker must end before that boundary to be matched in full).
        let past = format!("{}wp-json", "x".repeat(4096));
        let state = state_with_exchanges(vec![exchange(Vec::new(), Some(past))]);
        assert!(tech_context(&state).0.is_empty());
        // Marker begins at 4080 and ends at 4087, entirely within the head.
        let inside = format!("{}wp-json", "x".repeat(4080));
        let state = state_with_exchanges(vec![exchange(Vec::new(), Some(inside))]);
        assert_eq!(tech_context(&state).0, ["wordpress"]);
    }

    #[test]
    fn chain_siblings_cover_core_classes() {
        assert!(chain_siblings_pub("idor").contains(&"authorization"));
        assert!(chain_siblings_pub("ssrf").contains(&"sensitive-data-exposure"));
        assert!(!chain_siblings_pub("unknown-class").is_empty());
    }

    #[test]
    fn probe_actions_cover_typed_classes_only() {
        assert_eq!(probe_action_for_class("cors"), Some("cors_check"));
        assert_eq!(
            probe_action_for_class("insecure-cookie-flags"),
            Some("cookie_flags")
        );
        assert_eq!(
            probe_action_for_class("graphql-introspection"),
            Some("graphql_introspect")
        );
        assert_eq!(probe_action_for_class("idor"), None);
        assert_eq!(probe_action_for_class("sqli"), None);
    }
}
