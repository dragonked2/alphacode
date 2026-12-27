//! Progressive tool disclosure: decide which tool *definitions* are advertised
//! to the model on a given request.
//!
//! # Why this exists
//!
//! Measured on the real registry (81 tools), the static prompt prefix sent on
//! every request was ~61.5k tokens: 26.6k of that was tool input schemas, 9.5k
//! tool descriptions, 22.8k the always-on system prompt. Paying that on every
//! turn is waste — the model cannot read 81 schemas at once, and most of them
//! are irrelevant to the turn at hand (a Rust build needs neither `sqlmap` nor
//! `volatility`).
//!
//! Crucially, [`Registry`](crate::tool::Registry) already separates
//! *execution* from *advertisement*: `self.tools` holds every tool and stays
//! callable, while `definitions()` returns the prompt-visible subset. So we can
//! advertise a small tier and still execute anything the session has enabled.
//!
//! # Tiers
//!
//! * [`ToolTier::Core`] — everything needed to read, edit, run, search, fetch,
//!   plan, and ask the user. Always advertised.
//! * [`ToolTier::Standard`] — core plus the general-purpose surface a coding or
//!   research turn plausibly needs (browser, httpflow, memory, skills, swarm,
//!   scheduling, self-dev). Advertised by default.
//! * [`ToolTier::Extended`] — specialized families (recon/offensive binaries,
//!   CTF/forensics, media, cloud). Promoted on demand.
//!
//! Promotion is sticky per session: once a tool has been advertised it stays
//! advertised, so the model's learned call shape never rots mid-task.

use std::collections::HashSet;

use crate::alphacode_message_types::ToolDefinition;

/// Advertisement tier for a tool definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolTier {
    /// Always advertised: the minimal surface needed to do any work.
    Core,
    /// Advertised by default: general-purpose productivity surface.
    Standard,
    /// Promoted on demand: specialized families.
    Extended,
}

impl ToolTier {
    /// Whether this tier is advertised without an explicit promotion.
    pub fn is_default_visible(self, policy: DisclosurePolicy) -> bool {
        match policy {
            // `Legacy` reproduces pre-disclosure behaviour: advertise everything.
            DisclosurePolicy::Legacy => true,
            DisclosurePolicy::Progressive => match self {
                ToolTier::Core | ToolTier::Standard => true,
                ToolTier::Extended => false,
            },
        }
    }
}

/// How aggressively to hide tool definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisclosurePolicy {
    /// Advertise every enabled tool on every request (old behaviour, opt-in).
    Legacy,
    /// Advertise `Core` + `Standard`; promote `Extended` on demand.
    #[default]
    Progressive,
}

impl DisclosurePolicy {
    /// Parse a config/env value. Unknown values fall back to `Progressive`.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "legacy" | "off" | "all" | "full" | "0" | "false" | "no" => Self::Legacy,
            _ => Self::Progressive,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Progressive => "progressive",
        }
    }
}

pub const CORE_TOOLS: &[&str] = &[
    "read",
    "write",
    "edit",
    "apply_patch",
    "bash",
    "alphagrep",
    "code_nav",
    "grep",
    "file_grep",
    "ls",
    "glob",
    "webfetch",
    "websearch",
    "todo",
    "skill_manage",
    "memory",
    "tool_help",
];

pub const EXTENDED_TOOLS: &[&str] = &[
    "authorization_review",
    "investigation",
    "hunt_reasoning",
    "ctf_web_recon",
    // Redundant editing variants — `edit`/`apply_patch` cover the same work.
    "multiedit",
    "patch",
    // Orchestration and background surfaces.
    "plan",
    "mission",
    "invalid",
    "swarm",
    "batch",
    "bg",
    "cron",
    "schedule",
    "initiative",
    "selfdev",
    "self_improve",
    "conversation_search",
    "session_search",
    "side_panel",
    "doctor",
    // Desktop / OS integration.
    "open",
    "clipboard",
    // CAD / BIM design files.
    "cad_inspect",
    "cad_dxf",
    "image_generation",
    "gmail",
    // Recon / offensive binaries.
    "subfinder",
    "dnsx",
    "assetfinder",
    "amass",
    "httpx",
    "httprobe",
    "gau",
    "waybackurls",
    "katana",
    "hakrawler",
    "gospider",
    "cariddi",
    "meg",
    "ffuf",
    "feroxbuster",
    "gobuster",
    "gf",
    "qsreplace",
    "anew",
    "kxss",
    "dalfox",
    "corsy",
    "crlfuzz",
    "sqlmap",
    "nikto",
    "nuclei",
    "nmap",
    "naabu",
    "httpflow",
    "http",
    "oob",
    "har",
    "ws",
    "graphql",
    "probe",
    "scrapling",
    // Bundle inventory: pairs with the recon family above and is only
    // needed on an SPA target, so it stays off the everyday surface.
    "recon_js",
    "unfurl",
    "jwt",
    // CTF / forensics / reverse engineering.
    "pwntools",
    "binwalk",
    "steghide",
    "radare2",
    "ghidra",
    "angr",
    "z3",
    "exiftool",
    "volatility",
    "tshark",
    "hashcat",
    "john",
    "flag_scanner",
    "challenge_classifier",
    "ctf_auto_solver",
    "browser",
    "desktop",
    "macos_computer_use",
    "discover_tools",
];

/// Built-in tool names known statically (core + extended tiers). Used to
/// catch typos in `--tools`/`--disabled-tools` before startup; MCP/plugin
/// names (namespaced with `__`) are not in this set and stay valid.
pub fn is_known_builtin_tool(name: &str) -> bool {
    CORE_TOOLS
        .iter()
        .chain(EXTENDED_TOOLS.iter())
        .any(|tool| tool.eq_ignore_ascii_case(name))
}

/// Closest known built-in tool name within edit distance 2, for
/// did-you-mean errors on likely typos.
pub fn closest_builtin_tool(name: &str) -> Option<&'static str> {
    fn distance(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let mut prev: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut cur = vec![i];
            for j in 1..=b.len() {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost));
            }
            prev = cur;
        }
        prev[b.len()]
    }
    let lowered = name.to_ascii_lowercase();
    CORE_TOOLS
        .iter()
        .chain(EXTENDED_TOOLS.iter())
        .map(|tool| (*tool, distance(&lowered, tool)))
        .filter(|(_, d)| *d <= 2)
        .min_by_key(|(_, d)| *d)
        .map(|(tool, _)| tool)
}

/// Tier for a tool by name.
///
/// Unknown tools (MCP servers, plugins, future additions) default to
/// [`ToolTier::Standard`]: a tool we do not recognise should never be hidden by
/// accident, because hiding it would silently remove a capability the user
/// installed.
pub fn tier_for(name: &str) -> ToolTier {
    // External namespaces have their own semantics and must not be hidden just
    // because a leaf happens to match a specialized built-in tool.
    if name.contains("__") {
        return ToolTier::Standard;
    }
    let leaf = name;

    // --- Core: the day-to-day surface. Read, write, run, search, fetch, plan,
    // remember, and ask. This is what a coding or research turn actually uses;
    // everything else is one `tool_help` call away and costs nothing until then.

    // --- Extended: everything else. Specialized families, plus the tools that
    // are useful but not needed on a typical turn (editing variants, background
    // work, scheduling, coordination, discovery marketplace).

    if CORE_TOOLS.iter().any(|t| t.eq_ignore_ascii_case(leaf)) {
        return ToolTier::Core;
    }
    if EXTENDED_TOOLS.iter().any(|t| t.eq_ignore_ascii_case(leaf)) {
        return ToolTier::Extended;
    }
    // Unrecognised (MCP, plugins, new built-ins): keep visible.
    ToolTier::Standard
}

/// The hunt tool set: advertised as a unit when security mode engages.
///
/// Measured failure this fixes: progressive disclosure hid every hunt
/// tool except `bash`/`webfetch`, promotion depended on a `tool_help`
/// search that returned nothing for existing tools, and a real hunt
/// therefore ran on bash+webfetch alone. When the operator's task is a
/// security engagement, these schemas belong in the prompt from the
/// first request — the prompt prescribes `investigation`/`httpflow`
/// flows, so their contracts must be visible, not discoverable.
pub const HUNT_TOOLS: &[&str] = &[
    "http",
    "httpflow",
    "oob",
    "har",
    "ws",
    "graphql",
    "probe",
    "investigation",
    "jwt",
    "batch",
    "hunt_reasoning",
    "authorization_review",
    "browser",
    "swarm",
    // Scanner family named in the brief: hidden = unused in measured
    // hunts, and the brief already spends tokens naming them. Hits
    // remain leads, never findings.
    "sqlmap",
    "dalfox",
    "kxss",
    "ffuf",
    "corsy",
    "crlfuzz",
    "nuclei",
    // Recon family: the recon phase is where a hunt starts, so hiding
    // these behind a `tool_help` round-trip hid the phase's own tools.
    // Same rule as the scanners above — hits are leads, never findings,
    // and scope gates apply at dispatch regardless of advertisement.
    "subfinder",
    "dnsx",
    "httpx",
    "katana",
    "gau",
    "waybackurls",
    "feroxbuster",
    "gobuster",
    "nmap",
    "naabu",
    "nikto",
    "recon_js",
    "scrapling",
];

/// One-line capability + limit for each hunt tool, for the capability
/// manifest injected at hunt start. Kept beside [`HUNT_TOOLS`] and
/// test-asserted to cover it exactly, so the manifest cannot silently
/// drift from the advertised set.
pub const HUNT_TOOL_MANIFEST: &[(&str, &str)] = &[
    (
        "httpflow",
        "stateful HTTP: named cookie-jar sessions per actor, set_auth, import_cookies, compare_actors/compare_preview differentials; exchanges are recorded as evidence. Terminal response headers are surfaced in full (ordered, duplicates kept, Set-Cookie values fingerprinted with attributes intact); race responses carry no headers.",
    ),
    (
        "http",
        "raw HTTP with full wire control: any method, duplicate headers, host-header override, chunked framing, timing. Use for desync/header/blind classes httpflow cannot evidence.",
    ),
    (
        "oob",
        "out-of-band callback listener for blind SSRF/XXE/command injection: start returns a token callback_url, start_dns binds a UDP DNS listener (embed <label>.<token>.<base_domain> when only the resolver leaks), poll reads hits with peer IP + probe label, response_body serves an external DTD. Bound: target must route back to this host (lab/LAN, forwarded port, operator tunnel, delegated subdomain); loopback proves nothing against a remote target.",
    ),
    (
        "har",
        "HAR traffic corpus: record/search/list/replay hunt exchanges (credential values redacted); har:<index> is the evidence ref class-proof artifacts cite.",
    ),
    (
        "ws",
        "WebSocket probe: connect with auth headers, send frames, collect replies — authz-on-subscribe and cross-tenant channel classes.",
    ),
    (
        "graphql",
        "GraphQL depth: introspection, batch-array and alias amplification, single query with variables; typed signals, exchanges recorded to HAR.",
    ),
    (
        "probe",
        "native typed probes, bounded and non-destructive: decoy_check (static lure scan — instruction text, planted credentials, serialized blobs, canary markers; never executes/deserializes), cors_check, cookie_flags, host_header, security_headers/clickjacking, graphql_introspect, takeover_fingerprint (CNAME confirmation still required), storage_listing. Typed verdict + signals + exchanges; a hit is a candidate, never a finding — record via investigation classify_control.",
    ),
    (
        "investigation",
        "engagement state machine: propose/plan/next/execute hypotheses with controls and attempt budgets, attach evidence, verify proofs, finalize_finding through the 7 gates, ingest_directory commits a fetched program directory as the scored shortlist (pick #1 queued for rotation, published scope prefetched), export the ledger. This is the hunt's memory — leads recorded here survive compaction and resume.",
    ),
    (
        "jwt",
        "inspect/decode JSON Web Tokens and forge HS-family variants for alg-confusion and weak-secret tests (JSON action API, not CLI syntax).",
    ),
    (
        "batch",
        "run independent calls together; mutating calls still serialize, so batch is breadth, not a race primitive.",
    ),
    (
        "hunt_reasoning",
        "offline structural reasoning: invariants, counterexamples, and experiment design for a stalled lead.",
    ),
    (
        "authorization_review",
        "offline authorization evidence matrix: ownership/tenant/IDOR-BOLA false-positive control review before claiming.",
    ),
    (
        "browser",
        "interactive pages and existing Firefox tabs via the connected bridge; for human-gated setup (login/MFA) and DOM-only surfaces, not ordinary HTTP probing. Needs the live bridge — verify readiness before depending on it.",
    ),
    (
        "swarm",
        "parallel worker sessions: spawn independent leads/surfaces as task-graph nodes (label auto-derived, nodes from ranked queue) so breadth runs in parallel while the main loop goes depth-first on warm candidates. Workers record evidence back through investigation attach; scope and proof gates apply to every worker.",
    ),
    (
        "sqlmap",
        "SQLi automation after manual rungs; verify every hit by hand",
    ),
    (
        "dalfox",
        "XSS candidate generation; verify execution context by hand",
    ),
    ("kxss", "reflected-parameter XSS candidate generation"),
    ("ffuf", "content/parameter discovery with rate limits"),
    ("corsy", "CORS misconfiguration scanning"),
    ("crlfuzz", "CRLF injection scanning"),
    ("nuclei", "known-pattern template scanning; hits are leads"),
    (
        "subfinder",
        "passive subdomain enumeration for domain/org-scope asset discovery",
    ),
    (
        "dnsx",
        "DNS resolution and record extraction (A/AAAA/CNAME/MX/NS/TXT)",
    ),
    (
        "httpx",
        "live-host HTTP probing and fingerprinting: status, tech, TLS",
    ),
    (
        "katana",
        "web crawling for endpoint mapping after direct-test triage",
    ),
    (
        "gau",
        "known-URL collection for a domain from passive archives",
    ),
    (
        "waybackurls",
        "historical URLs for a domain from the Wayback Machine",
    ),
    (
        "feroxbuster",
        "content discovery: hidden directories, files, endpoints",
    ),
    ("gobuster", "directory, DNS, and vhost brute-forcing"),
    ("nmap", "port scanning and service/OS detection"),
    ("naabu", "fast port scanning of discovered hosts"),
    (
        "nikto",
        "web-server known-issue and misconfiguration scanning; hits are leads",
    ),
    (
        "recon_js",
        "client JS bundle inventory: API paths, hosts, params, flags, verbs",
    ),
    (
        "scrapling",
        "fetch/extract web content incl. browser rendering for JS-heavy pages",
    ),
];

/// Render the hunt capability manifest: every hunt tool with what it
/// does and where it stops, plus the non-tool actions a hunt can take.
/// Generated from [`HUNT_TOOL_MANIFEST`]; `skills_line` carries the
/// live skill/reference counts from the registry so this stays truthful
/// as the corpus grows.
pub fn hunt_capability_manifest(skills_line: &str) -> String {
    let mut out =
        String::from("\n## Capability manifest (what you can actually do in this hunt)\n");
    for (name, line) in HUNT_TOOL_MANIFEST {
        out.push_str(&format!("- `{name}` — {line}\n"));
    }
    out.push_str(
        "- `skill_manage` — search/load/read skills and their references; \
         class playbooks (hunt-idor, hunt-upload, …) are references of `bugbounty`, \
         loadable by exact name. Search matches reference names and descriptions.\n",
    );
    out.push_str(
        "- `todo` — the hunt scaffold and coverage accounting; an empty todo list \
         is not completion while classes remain not-tried.\n",
    );
    out.push_str(
        "- `swarm` / subagents — delegate independent recon or class sweeps in \
         parallel; reconcile their evidence yourself, never paste unverified claims.\n",
    );
    out.push_str(
        "- `bash` — curl/python for what first-party tools cannot express; \
         prefer httpflow/http so exchanges are recorded as evidence.\n",
    );
    if !skills_line.is_empty() {
        out.push_str(&format!("- Skills: {skills_line}\n"));
    }
    out.push_str(
        "Registration is not readiness: a tool may still need an installed binary, \
         a live bridge, or an authenticated session. Verify with the smallest call, \
         and treat a tool failure as UNKNOWN, never as a negative result.\n",
    );
    out
}

/// Which tool definitions to advertise for one request.
#[derive(Debug, Clone, Default)]
pub struct DisclosureSelection {
    /// Tool names explicitly promoted in this session.
    promoted: HashSet<String>,
}

impl DisclosureSelection {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a promotion. Returns `true` when this is a new promotion (i.e. the
    /// advertised set actually grows).
    pub fn promote(&mut self, name: &str) -> bool {
        self.promoted.insert(name.to_string())
    }

    /// Promote the whole hunt tool set (security mode engaged).
    /// Returns how many were newly promoted.
    pub fn promote_hunt_tools(&mut self) -> usize {
        self.promote_all(HUNT_TOOLS.iter().copied())
    }

    /// Promote a whole family by explicit name list.
    pub fn promote_all<I, S>(&mut self, names: I) -> usize
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        names
            .into_iter()
            .filter(|n| self.promoted.insert(n.as_ref().to_string()))
            .count()
    }

    /// Promote every tool that matches a case-insensitive substring query, plus
    /// (for a family query like "recon") every tool whose name contains the
    /// query. Returns the names newly promoted.
    pub fn promote_matching(&mut self, query: &str, candidates: &[String]) -> Vec<String> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut promoted = Vec::new();
        for name in candidates {
            if name.to_ascii_lowercase().contains(&needle) && self.promoted.insert(name.clone()) {
                promoted.push(name.clone());
            }
        }
        promoted
    }

    pub fn is_promoted(&self, name: &str) -> bool {
        self.promoted.contains(name)
    }

    pub fn promoted_count(&self) -> usize {
        self.promoted.len()
    }

    /// Decide whether one tool should be advertised.
    ///
    /// `extra_promoted` carries promotions recorded outside this value (the
    /// session-scoped `tool_help` registry). Keeping it a parameter instead of a
    /// global lookup keeps this type pure and testable.
    pub fn is_visible(
        &self,
        name: &str,
        policy: DisclosurePolicy,
        forced_visible: &HashSet<String>,
        extra_promoted: &HashSet<String>,
    ) -> bool {
        // An explicit allow-list (CLI `--tools`, config `[tools].enabled`, ACP
        // profile) is a user statement of intent: always honour it.
        if forced_visible.contains(name) {
            return true;
        }
        if self.promoted.contains(name) || extra_promoted.contains(name) {
            return true;
        }
        tier_for(name).is_default_visible(policy)
    }

    /// Filter a definition list down to the advertised subset, preserving order.
    pub fn apply(
        &self,
        definitions: &mut Vec<ToolDefinition>,
        policy: DisclosurePolicy,
        forced_visible: &HashSet<String>,
        extra_promoted: &HashSet<String>,
    ) {
        if policy == DisclosurePolicy::Legacy {
            return;
        }
        definitions
            .retain(|def| self.is_visible(&def.name, policy, forced_visible, extra_promoted));
    }
}

/// Extended-tier tools an allowlist force-advertises before this counts as a
/// wholesale allowlist defeating progressive disclosure. A short explicit
/// list is a user statement of intent; a config-generated list naming most
/// of the registry re-advertises every schema on every request.
pub const FORCED_EXTENDED_WARNING_THRESHOLD: usize = 16;

/// How many otherwise-hidden (Extended) tools `forced_visible` advertises,
/// when that count is large enough to warn about. `None` under the legacy
/// policy (everything is advertised anyway) and for small explicit lists.
pub fn forced_extended_warning_count(
    policy: DisclosurePolicy,
    forced_visible: &HashSet<String>,
) -> Option<usize> {
    if policy != DisclosurePolicy::Progressive {
        return None;
    }
    let count = forced_visible
        .iter()
        .filter(|name| tier_for(name) == ToolTier::Extended)
        .count();
    (count > FORCED_EXTENDED_WARNING_THRESHOLD).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    #[test]
    fn core_tools_are_always_visible() {
        let sel = DisclosureSelection::new();
        let forced = HashSet::new();
        let none = HashSet::new();
        for name in ["read", "write", "edit", "bash", "alphagrep", "todo"] {
            assert!(
                sel.is_visible(name, DisclosurePolicy::Progressive, &forced, &none),
                "{name} must stay advertised"
            );
        }
    }

    #[test]
    fn extended_tools_are_hidden_until_promoted() {
        let mut sel = DisclosureSelection::new();
        let forced = HashSet::new();
        let none = HashSet::new();
        assert!(!sel.is_visible("sqlmap", DisclosurePolicy::Progressive, &forced, &none));
        assert!(sel.promote("sqlmap"));
        assert!(sel.is_visible("sqlmap", DisclosurePolicy::Progressive, &forced, &none));
        // Idempotent: promoting twice is not a new promotion.
        assert!(!sel.promote("sqlmap"));
    }

    #[test]
    fn legacy_policy_advertises_everything() {
        let sel = DisclosureSelection::new();
        let forced = HashSet::new();
        let none = HashSet::new();
        assert!(sel.is_visible("volatility", DisclosurePolicy::Legacy, &forced, &none));
    }

    #[test]
    fn unknown_tools_stay_visible() {
        let sel = DisclosureSelection::new();
        let forced = HashSet::new();
        let none = HashSet::new();
        // MCP and plugin tools must never be hidden by accident.
        assert!(sel.is_visible(
            "mcp__github__create_issue",
            DisclosurePolicy::Progressive,
            &forced,
            &none
        ));
        assert!(sel.is_visible(
            "some_future_tool",
            DisclosurePolicy::Progressive,
            &forced,
            &none
        ));
    }

    #[test]
    fn explicit_allow_list_wins_over_tier() {
        let sel = DisclosureSelection::new();
        let mut forced = HashSet::new();
        forced.insert("sqlmap".to_string());
        let none = HashSet::new();
        assert!(sel.is_visible("sqlmap", DisclosurePolicy::Progressive, &forced, &none));
    }

    #[test]
    fn external_namespaces_are_not_filtered_by_builtin_names() {
        assert_eq!(tier_for("mcp__filesystem__read"), ToolTier::Standard);
        assert_eq!(tier_for("mcp__x__sqlmap"), ToolTier::Standard);
    }

    #[test]
    fn apply_filters_in_place_and_preserves_order() {
        let mut sel = DisclosureSelection::new();
        sel.promote("nmap");
        let forced = HashSet::new();
        let none = HashSet::new();
        let mut defs = vec![
            def("read"),
            def("sqlmap"),
            def("nmap"),
            def("volatility"),
            def("write"),
        ];
        sel.apply(&mut defs, DisclosurePolicy::Progressive, &forced, &none);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["read", "nmap", "write"]);
    }

    /// Every tool the registry registers must be explicitly Tiered. A tool that
    /// falls through to `Standard` is advertised on every request, so an
    /// unclassified addition silently re-inflates the prompt budget.
    #[test]
    fn every_registered_builtin_tool_is_classified() {
        let unclassified: Vec<String> = super::super::known_tool_names()
            .into_iter()
            .filter(|name| {
                // MCP and plugin tools are deliberately left visible.
                !name.starts_with("mcp__") && tier_for(name) == ToolTier::Standard
            })
            .collect();
        assert!(
            unclassified.is_empty(),
            "these built-in tools are not classified in Core or Extended and would be              advertised every turn: {unclassified:?}. Add them to disclosure::tier_for."
        );
    }

    #[test]
    fn policy_parse_accepts_legacy_aliases() {
        for raw in ["legacy", "OFF", "all", "full", "0", "false", "no"] {
            assert_eq!(
                DisclosurePolicy::parse(raw),
                DisclosurePolicy::Legacy,
                "{raw}"
            );
        }
        for raw in ["progressive", "on", "", "anything-else"] {
            assert_eq!(
                DisclosurePolicy::parse(raw),
                DisclosurePolicy::Progressive,
                "{raw}"
            );
        }
    }

    #[test]
    fn hunt_tools_are_extended_until_security_mode_promotes_them() {
        let mut sel = DisclosureSelection::new();
        let forced = HashSet::new();
        let none = HashSet::new();
        for name in HUNT_TOOLS {
            assert_eq!(
                tier_for(name),
                ToolTier::Extended,
                "{name} must stay out of ordinary turns"
            );
            assert!(!sel.is_visible(name, DisclosurePolicy::Progressive, &forced, &none));
        }
        assert_eq!(sel.promote_hunt_tools(), HUNT_TOOLS.len());
        for name in HUNT_TOOLS {
            assert!(
                sel.is_visible(name, DisclosurePolicy::Progressive, &forced, &none),
                "{name} must be advertised once security mode engages"
            );
        }
        // Idempotent: re-engaging security mode does not re-promote.
        assert_eq!(sel.promote_hunt_tools(), 0);
    }

    #[test]
    fn recon_family_is_promoted_with_the_hunt_set() {
        // The recon phase's own tools must not sit Extended-hidden
        // behind a tool_help round-trip during a hunt.
        for name in [
            "subfinder",
            "dnsx",
            "httpx",
            "katana",
            "gau",
            "waybackurls",
            "feroxbuster",
            "gobuster",
            "nmap",
            "naabu",
            "nikto",
            "recon_js",
            "scrapling",
        ] {
            assert!(HUNT_TOOLS.contains(&name), "{name} missing from HUNT_TOOLS");
        }
    }

    #[test]
    fn manifest_covers_exactly_the_hunt_tool_set() {
        let manifest_names: Vec<&str> = HUNT_TOOL_MANIFEST.iter().map(|(name, _)| *name).collect();
        for name in HUNT_TOOLS {
            assert!(
                manifest_names.contains(name),
                "{name} advertised but missing from the capability manifest"
            );
        }
        assert_eq!(manifest_names.len(), HUNT_TOOLS.len());
        let rendered = hunt_capability_manifest("46 skills; bugbounty carries 86 references");
        for name in HUNT_TOOLS {
            assert!(
                rendered.contains(&format!("`{name}`")),
                "{name} in manifest"
            );
        }
        assert!(rendered.contains("86 references"));
        assert!(rendered.contains("skill_manage"));
    }

    #[test]
    fn forced_extended_warning_only_for_wholesale_allowlists() {
        // A short explicit list never warns, even naming Extended tools.
        let small: HashSet<String> = ["sqlmap", "nmap", "read"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            forced_extended_warning_count(DisclosurePolicy::Progressive, &small),
            None
        );
        // A wholesale allowlist (more Extended tools than the threshold)
        // warns with the exact hidden-tier count.
        let wholesale: HashSet<String> = [
            "sqlmap", "nmap", "nikto", "nuclei", "ffuf", "katana", "gau", "dnsx", "amass", "httpx",
            "jwt", "httpflow", "batch", "bg", "plan", "swarm", "browser", "desktop", "read",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(wholesale.len() > FORCED_EXTENDED_WARNING_THRESHOLD);
        assert_eq!(
            forced_extended_warning_count(DisclosurePolicy::Progressive, &wholesale),
            Some(wholesale.len() - 1)
        );
        // Legacy advertises everything by design: nothing to warn about.
        assert_eq!(
            forced_extended_warning_count(DisclosurePolicy::Legacy, &wholesale),
            None
        );
        assert_eq!(
            forced_extended_warning_count(DisclosurePolicy::Progressive, &HashSet::new()),
            None
        );
    }

    #[test]
    fn promote_matching_finds_family_members() {
        let mut sel = DisclosureSelection::new();
        let candidates: Vec<String> = ["subfinder", "httpx", "read", "sqlmap"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let promoted = sel.promote_matching("sql", &candidates);
        assert_eq!(promoted, vec!["sqlmap".to_string()]);
    }
}
