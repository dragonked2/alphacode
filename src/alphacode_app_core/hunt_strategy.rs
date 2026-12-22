//! Adaptive hunt strategy: the runtime decision layer over engagement
//! state.
//!
//! Measured failure this closes: coverage, scoring and plateau rules
//! were displayed to the model but nothing consumed them — the
//! 103-class matrix produced a report, not work; breadth ate whole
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
        _ => &["authorization", "sensitive-data-exposure"],
    }
}

/// Tech-stack fingerprints from recorded exchanges: server/framework
/// header values and cookie *names* only (values are never retained).
/// Each fingerprint carries class priors — the same stack tends to
/// break in the same places, so priors order the breadth sweep.
fn tech_context(state: &EngagementRuntime) -> (Vec<String>, Vec<&'static str>) {
    let mut stacks: BTreeSet<String> = BTreeSet::new();
    let mut priors: BTreeSet<&'static str> = BTreeSet::new();
    let mut note = |stack: &str, classes: &[&'static str]| {
        stacks.insert(stack.to_string());
        priors.extend(classes.iter().copied());
    };
    for exchange in state.exchanges.iter().rev().take(300) {
        for (name, value) in &exchange.response_headers {
            let name = name.to_ascii_lowercase();
            let value_l = value.to_ascii_lowercase();
            if name == "x-powered-by" && value_l.contains("php") {
                note(
                    "php",
                    &["sqli", "file-upload", "path-traversal", "deserialization"],
                );
            }
            if name == "x-powered-by" && value_l.contains("express") {
                note(
                    "node-express",
                    &["prototype-pollution", "nosql", "jwt", "ssrf"],
                );
            }
            if name == "server" && value_l.contains("nginx") {
                note(
                    "nginx",
                    &["path-traversal", "request-smuggling", "cache-poisoning"],
                );
            }
            if name == "server" && value_l.contains("apache") {
                note(
                    "apache",
                    &["path-traversal", "ssi-injection", "backup-file-exposure"],
                );
            }
            if name == "x-aspnet-version" || value_l.contains("asp.net") {
                note("aspnet", &["deserialization", "path-traversal", "xxe"]);
            }
            if name == "set-cookie" {
                let cookie = value_l.split('=').next().unwrap_or("");
                if cookie.contains("phpsessid") {
                    note("php", &["sqli", "file-upload", "path-traversal"]);
                }
                if cookie.contains("jsessionid") {
                    note(
                        "java",
                        &[
                            "deserialization",
                            "ssti",
                            "xxe",
                            "expression-language-injection",
                        ],
                    );
                }
                if cookie.contains("laravel") {
                    note("laravel", &["mass-assignment", "deserialization", "sqli"]);
                }
                if cookie.contains("django") || cookie.contains("csrftoken") {
                    note("django", &["ssti", "idor", "csrf"]);
                }
                if cookie.contains("rails") || cookie.contains("_session_id") {
                    note("rails", &["mass-assignment", "idor", "deserialization"]);
                }
            }
        }
        if let Some(body) = &exchange.response_body {
            let head: String = body
                .chars()
                .take(4096)
                .collect::<String>()
                .to_ascii_lowercase();
            if head.contains("/wp-content/") || head.contains("wp-json") {
                note("wordpress", &["file-upload", "sqli", "xss", "apikey-leak"]);
            }
            if head.contains("__next_data__") || head.contains("/_next/") {
                note(
                    "nextjs",
                    &["nextjs-server-actions", "rsc-rce", "ssrf", "idor"],
                );
            }
            if head.contains("graphql") && head.contains("__schema") {
                note(
                    "graphql-api",
                    &["graphql-introspection", "graphql-batching", "authorization"],
                );
            }
        }
    }
    (stacks.into_iter().collect(), priors.into_iter().collect())
}

/// The strategy directive for the engagement's current state.
pub fn strategy(state: &EngagementRuntime) -> Value {
    let investigation = &state.research.investigation;
    let leads: Vec<_> = investigation.leads().values().collect();
    let confirmed = crate::operator_handoff::confirmed_findings(state).len();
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
    let quick_wins = state.coverage.quick_wins();
    let setup_gaps = state.coverage.setup_gaps();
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
             the fixture handoff current; blocked prerequisites are the operator's move, \
             not a reason for the hunt to idle.",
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
            json!({
                "surface": gap.surface,
                "class": gap.class,
                "priority": (gap.priority * 100.0).round() / 100.0,
                "needs_setup": gap.needs_setup,
                "action": "investigation action=next auto-seeds top quick wins as leads; plan the seeded lead with controls and execute",
            })
        })
        .collect();

    // Chaining: every warm/confirmed lead names its sibling classes on
    // the same asset that have no lead yet.
    let mut chain_suggestions: Vec<Value> = Vec::new();
    for lead in leads.iter().filter(|lead| {
        matches!(
            lead.status,
            InvestigationStatus::Supported | InvestigationStatus::Validated
        )
    }) {
        for sibling in chain_siblings_pub(&lead.category) {
            let exists = leads
                .iter()
                .any(|other| other.asset == lead.asset && other.category == *sibling);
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
    let hosts: BTreeSet<String> = leads.iter().map(|lead| host_of(&lead.asset)).collect();
    for lead in leads.iter().filter(|lead| {
        matches!(
            lead.status,
            InvestigationStatus::Supported | InvestigationStatus::Validated
        )
    }) {
        for host in &hosts {
            if *host == host_of(&lead.asset) {
                continue;
            }
            let exists = leads
                .iter()
                .any(|other| host_of(&other.asset) == *host && other.category == lead.category);
            if !exists && cross_asset.len() < 8 {
                cross_asset.push(json!({
                    "host": host,
                    "class": lead.category,
                    "evidence_host": host_of(&lead.asset),
                    "action": "same class yielded on a sibling host; test it here before lower-prior classes",
                }));
            }
        }
    }

    // Auth + WAF posture from recorded exchanges.
    let recent: Vec<_> = state.exchanges.iter().rev().take(200).collect();
    let authenticated = recent
        .iter()
        .filter(|exchange| {
            exchange
                .request_header_names
                .iter()
                .any(|name| name == "authorization" || name == "cookie")
        })
        .count();
    let forbidden = recent.iter().filter(|e| e.status == 403).count();
    let waf_likely = recent.iter().any(|exchange| {
        exchange.response_headers.iter().any(|(name, value)| {
            let name = name.to_ascii_lowercase();
            name == "cf-ray"
                || name.starts_with("x-sucuri")
                || name == "x-akamai-transformed"
                || (name == "server"
                    && (value.to_ascii_lowercase().contains("cloudflare")
                        || value.to_ascii_lowercase().contains("akamai")))
        })
    });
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
        "setup_gap_count": setup_gaps.len(),
        "setup_note": "setup gaps need fixtures/second actors: start provisioning early via the fixture handoff, hunt independent surfaces meanwhile",
        "chain_suggestions": chain_suggestions,
        "cross_asset_transfer": cross_asset,
        "blind_classes_untried": blind_untried,
        "oob_listener_started": oob_started,
        "context": {
            "tech_stack": stacks,
            "class_priors": priors,
            "authenticated_exchanges_recent": authenticated,
            "recent_exchanges": recent.len(),
            "session_guard": state.session_guard.is_some(),
            "auth_note": if authenticated == 0 && !recent.is_empty() {
                "no authenticated exchange recorded yet: auth-walled classes (idor/authorization/business-logic) cannot yield until a fixture session exists; request it and hunt anonymous surface meanwhile"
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
        "autonomy": "Inside installed scope, run autonomously to completion or PARTIAL: do not ask the operator mid-hunt for permission to test in-scope surface. Operator handoff is only for genuine prerequisites — scope grant, credential fixtures, submission decision — recorded as artifacts while independent work continues.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_siblings_cover_core_classes() {
        assert!(chain_siblings_pub("idor").contains(&"authorization"));
        assert!(chain_siblings_pub("ssrf").contains(&"sensitive-data-exposure"));
        assert!(!chain_siblings_pub("unknown-class").is_empty());
    }
}
