use serde::{Deserialize, Serialize};

use super::finding::VulnerabilityClass;
use super::hypothesis::Hypothesis;
use super::scope::LiveScope;

/// A security skill descriptor — what it covers and when to use it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecuritySkillDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub family: SkillFamily,
    pub applicable_tech: Vec<String>,
    pub applicable_vuln_classes: Vec<String>,
    pub required_phase: Vec<String>,
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillFamily {
    Recon,
    Authentication,
    Authorization,
    WebVuln,
    Logic,
    ModernTargets,
    CodeAnalysis,
    Ctf,
    Reporting,
    Web3,
    ApiSecurity,
    CloudSecurity,
    ContainerSecurity,
    NetworkSecurity,
    Cryptography,
    Forensics,
    MalwareAnalysis,
    SocialEngineering,
    PhysicalSecurity,
    IotSecurity,
    MobileSecurity,
}

impl SkillFamily {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Recon => "recon",
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::WebVuln => "web_vuln",
            Self::Logic => "logic",
            Self::ModernTargets => "modern_targets",
            Self::CodeAnalysis => "code_analysis",
            Self::Ctf => "ctf",
            Self::Reporting => "reporting",
            Self::Web3 => "web3",
            Self::ApiSecurity => "api_security",
            Self::CloudSecurity => "cloud_security",
            Self::ContainerSecurity => "container_security",
            Self::NetworkSecurity => "network_security",
            Self::Cryptography => "cryptography",
            Self::Forensics => "forensics",
            Self::MalwareAnalysis => "malware_analysis",
            Self::SocialEngineering => "social_engineering",
            Self::PhysicalSecurity => "physical_security",
            Self::IotSecurity => "iot_security",
            Self::MobileSecurity => "mobile_security",
        }
    }
}

/// Routing decision: which skills to load for a given context.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillRoute {
    pub skills: Vec<String>,
    pub rationale: String,
    pub confidence: f64,
    /// Classes the hypothesis named that have **no skill** for this
    /// engagement kind, each with the reason. Surfaced, never silently
    /// dropped: the operator and the user see "no skill for this
    /// class" instead of the hunt improvising a methodology — or
    /// worse, resolving to an unrelated skill by name collision.
    #[serde(default)]
    pub unsupported: Vec<String>,
}

/// Why a class has no hunting skill for a web target, or `None` when
/// the class is skill-supported. The memory-safety classes are binary
/// flaws: against a web target there is no methodology to load, and
/// the previous routing resolved them to `hunt-memory` — the *hunt
/// session* memory skill — by name collision, which is worse than no
/// skill because the hunt believed it had a methodology. ESI
/// injection and Unicode normalisation likewise have no bundled
/// methodology for web targets today.
pub fn web_unsupported_reason(class: &VulnerabilityClass) -> Option<&'static str> {
    match class {
        VulnerabilityClass::BufferOverflow
        | VulnerabilityClass::IntegerOverflow
        | VulnerabilityClass::FormatString
        | VulnerabilityClass::UseAfterFree
        | VulnerabilityClass::DoubleFree => Some(
            "memory-safety class: no web-target methodology exists; \
             pursue it only as a binary/source audit with the target's \
             artifacts, not as a web hunt",
        ),
        VulnerabilityClass::EsiInjection => Some(
            "ESI injection: no bundled methodology for web targets; \
             record the hypothesis and surface it to the user instead \
             of improvising",
        ),
        VulnerabilityClass::UnicodeNormalization => Some(
            "Unicode normalisation: no bundled methodology for web \
             targets; record the hypothesis and surface it to the user \
             instead of improvising",
        ),
        _ => None,
    }
}

/// Canonical bundled-skill key for a router-internal skill id.
///
/// The router's generators historically emitted descriptive ids (`ssrf`,
/// `xss`, `api-security`, `bypass-clte_smuggle`, ...) that do not exist in
/// the bundled corpus, so `skills_to_load` named skills the registry could
/// never resolve and the methodology was silently never loaded. This maps
/// every id that has a bundled equivalent to the canonical key used by
/// `bundled_skills.json` (a top-level skill name or a `bugbounty` reference
/// key). Ids with no bundled equivalent (language/framework deep-dives a
/// user may install themselves) pass through unchanged.
pub fn canonical_skill_id(id: &str) -> &str {
    match id {
        // Core hunt classes -> hunt-* reference keys
        "xss" | "dom-xss" | "dom-clobbering" | "post-message" => "hunt-xss",
        "sqli" | "sql-injection" | "ldap-injection" | "ldap-security" => "hunt-sqli",
        "nosqli" | "nosql-injection" | "nosql-security" => "hunt-nosql",
        "ssrf" => "hunt-ssrf",
        // Operator decision emissions (operator.rs): these three ids
        // are what the operator asks to load, and they resolved to
        // nothing before this mapping existed.
        "validation" => "finding-validation",
        "chain-analysis" => "chain-reasoning",
        "vulnerability-report" => "report",
        "idor" | "cross-tenant-access" | "missing-authorization" | "broken-access-control" => {
            "hunt-idor"
        }
        "ssti" => "hunt-ssti",
        "xxe" => "hunt-xxe",
        "lfi" | "symlink-attack" => "hunt-path-traversal",
        "csrf" => "hunt-csrf",
        "cors" => "hunt-cors",
        "open-redirect" => "hunt-open-redirect",
        "authentication-analysis" | "session-analysis" => "hunt-auth-bypass",
        "mfa-analysis" | "mfa-bypass" => "hunt-mfa",
        "bfla" | "mass-assignment" | "input-validation" | "api-abuse" | "api-security"
        | "api-discovery" | "rate-limit-bypass" | "pagination-abuse" | "soap-security"
        | "json-rpc-security" => "hunt-api",
        "race-condition" => "hunt-race",
        "business-logic" | "payment-manipulation" => "hunt-business-logic",
        "workflow-bypass" => "cross-feature-workflows",
        "file-upload" => "hunt-upload",
        "deserialization" | "python-deserialization" | "java-deserialization" => {
            "hunt-deserialization"
        }
        "clickjacking" | "host-header-injection" | "header-spoofing" => "hunt-headers",
        "source-leak-analysis" | "secret-analysis" | "hardcoded-credentials" => "hunt-apikey-leak",
        "command-injection" => "hunt-command-injection",
        "session-fixation" => "hunt-session",
        "crypto-analysis" => "hunt-crypto",
        "privilege-escalation" => "hunt-privilege-escalation",
        "information-disclosure" => "hunt-information-disclosure",
        "sensitive-data-exposure" => "hunt-sensitive-data-exposure",
        "security-misconfiguration" => "hunt-misconfiguration",
        "technology-fingerprinting" | "passive-recon" => "recon",
        "prototype-pollution" => "hunt-prototype-pollution",
        "graphql" | "graphql-introspection" | "graphql-batch-attack" => "hunt-graphql",
        "jwt-analysis" | "jwt-attack" => "hunt-jwt",
        "websocket" | "websocket-hijacking" => "hunt-websocket",
        "subdomain-takeover" => "hunt-subdomain-takeover",
        "cache-poisoning" | "cdn-cache-abuse" | "web-cache-deception" | "cache-security" => {
            "hunt-cache-poisoning"
        }
        "http-smuggling" => "hunt-desync",
        "oauth-analysis" | "oauth-misconfiguration" => "hunt-oauth",
        "saml-analysis" | "saml-injection" => "hunt-saml-sso",
        "http-response-splitting" | "email-header-injection" => "hunt-crlf",
        "password-reset-poisoning" => "hunt-account-recovery",
        // NOTE: the memory-safety ids (buffer-overflow, integer-overflow,
        // format-string, use-after-free, double-free) deliberately have
        // no arm here. They used to resolve to "hunt-memory" — the hunt
        // *session* memory skill — by name collision. They are
        // unsupported for web targets; see web_unsupported_reason.
        "vulnerable-components" => "supply-chain",
        "insufficient-logging" | "insufficient-monitoring" => "findings-lifecycle",
        "grpc" | "grpc-reflection" => "hunt-realtime",
        "spa-analysis"
        | "bundler-analysis"
        | "source-map-leak"
        | "pwa-security"
        | "javascript-analysis" => "recon-js",
        // WAF/encoding evasion has a dedicated playbook with the concrete
        // decode-order, charset, HPP and IP-obfuscation recipes; filter-bypass
        // and windows-auth-security stay on the general advanced skill.
        "waf-bypass" | "encoding-bypass" => "waf-encoding-bypass",
        "filter-bypass" | "windows-auth-security" => "advanced-techniques",
        "kubernetes"
        | "kubernetes-rbac"
        | "kubernetes-escape"
        | "containers"
        | "container-escape"
        | "serverless"
        | "serverless-security"
        | "web-server-security"
        | "search-engine-security"
        | "message-queue-security"
        | "database-security" => "network-cloud-triage",
        "cloud" | "cloud-misconfiguration" | "cloud-metadata-ssrf" | "iac-security" => {
            "cloud-config"
        }
        "webauthn" | "passkey" | "passkeys" | "fido" | "fido2" => "hunt-passkeys",
        "nextjs" => "hunt-nextjs",
        "mobile-security" | "mobile-api" => "hunt-mobile-api",
        // Technology-router ids whose bundled equivalents live under
        // different names. `skills_for_technology` emits these for
        // language/framework/infra detections; without arms they passed
        // through unchanged and resolved to nothing — the operator
        // collected them into `skills_to_load` as silent no-ops.
        "certificate-analysis" | "tls-security" | "vpn-security" | "network-security" => {
            "network-cloud-triage"
        }
        "crypto-attack" | "cryptography" => "crypto-audit",
        "dns-rebinding" => "hunt-ssrf",
        "dns-security" => "recon-deep",
        "dotnet-security" | "go-security" | "java-security" | "php-security"
        | "python-security" | "rails-security" | "rust-security" | "source-code-audit" => {
            "code-audit"
        }
        "firmware-analysis" | "iot-security" => "client-reverse",
        "hybrid-app-security" | "mobile-api-security" => "hunt-mobile-api",
        "http3" | "quic" | "http3-security" => "hunt-http3",
        // Per-technique bypass ids -> the skill that teaches the family
        "bypass-clte_smuggle" | "bypass-tete_obfuscation" | "bypass-h2_downgrade_desync" => {
            "hunt-desync"
        }
        "bypass-cache_deception" | "bypass-cache_poisoning_unkeyed" => "hunt-cache-poisoning",
        "bypass-jwt_alg_confusion" => "hunt-jwt",
        "bypass-graphql_alias_batch" => "hunt-graphql",
        "bypass-ssrf_redirect_relay" => "hunt-ssrf-advanced",
        // Encoding-bypass family techniques route to the dedicated
        // WAF/encoding playbook, which is where the concrete decode-order,
        // overlong, charset, HPP and IP-obfuscation recipes live. Business-
        // logic techniques route to the class playbook that reconstructs the
        // invariant before testing it.
        "bypass-double_url_encoding"
        | "bypass-unicode_overlong_utf8"
        | "bypass-charset_bypass"
        | "bypass-http_parameter_pollution"
        | "bypass-json_shape_bypass"
        | "bypass-method_override_variants" => "waf-encoding-bypass",
        "bypass-ip_obfuscation" => "hunt-ssrf-advanced",
        "bypass-price_manipulation"
        | "bypass-quantity_manipulation"
        | "bypass-coupon_reuse"
        | "bypass-workflow_skip"
        | "bypass-state_transition_bypass" => "hunt-business-logic",
        other if other.starts_with("bypass-") => "advanced-techniques",
        other => other,
    }
}

/// Routes skills based on live target analysis.
pub struct SkillRouter;

impl SkillRouter {
    /// Map router-internal ids to canonical bundled keys, preserving order
    /// and dropping duplicates created by the mapping.
    pub fn canonicalize(ids: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(ids.len());
        for id in ids {
            let canonical = canonical_skill_id(&id).to_string();
            if !out.contains(&canonical) {
                out.push(canonical);
            }
        }
        out
    }

    /// Recognize stack names without matching words such as "nextcloud".
    pub(crate) fn is_nodejs_stack(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        let words: Vec<_> = lower
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        words.iter().any(|word| {
            matches!(
                *word,
                "nextjs" | "nodejs" | "express" | "fastify" | "koa" | "nestjs"
            )
        }) || words
            .windows(2)
            .any(|pair| matches!(pair, ["next" | "node" | "nest", "js"]))
    }

    /// Determine which skills are relevant given the current scope and hypothesis.
    pub fn route(scope: &LiveScope, hypothesis: Option<&Hypothesis>) -> SkillRoute {
        let mut selected = Vec::new();
        let mut rationale_parts = Vec::new();
        let mut has_tech_signal = false;

        // Phase-based routing
        match scope.mode {
            super::scope::EngagementMode::Ctf => {
                selected.push("ctf".to_string());
                rationale_parts.push("CTF mode active".to_string());
            }
            super::scope::EngagementMode::BugBounty => {
                rationale_parts.push("Bug bounty engagement".to_string());
            }
            _ => {}
        }

        // Technology-based routing.
        //
        // `all_technologies()` aggregates the top-level list *plus* per-host
        // and per-subdomain fingerprints. Reading only `scope.technologies`
        // missed the common case where a fingerprint lands on a discovered
        // host, which silently skipped the entire web3 routing path (and any
        // other technology-specific skill) for exactly the targets most likely
        // to need it.
        for tech in scope.all_technologies() {
            let skills = Self::skills_for_technology(&tech.name);
            has_tech_signal |= !skills.is_empty();
            for skill in skills {
                if !selected.contains(&skill) {
                    selected.push(skill);
                    rationale_parts.push(format!("Technology: {}", tech.name));
                }
            }
        }

        // Defense-bypass ranking: fingerprints observed during recon are the
        // strongest shortlist signal, so route the top-ranked bypass techniques
        // as directly reachable skills. Ranked from the curated catalog in
        // [`super::bypass`] — deterministic, no model involvement.
        for technique in super::bypass::rank_for_scope(scope).into_iter().take(3) {
            let skill = format!("bypass-{}", technique.id);
            if !selected.contains(&skill) {
                selected.push(skill);
                rationale_parts.push(format!("Bypass: {}", technique.name));
            }
        }

        // Hypothesis-based routing
        let mut unsupported: Vec<String> = Vec::new();
        let mut has_hypothesis_signal = false;
        if let Some(h) = hypothesis {
            if let Some(reason) = web_unsupported_reason(&h.vuln_class) {
                // No skill for this class: surface it, do not improvise
                // one and do not let a name-collision skill stand in.
                let entry = format!("{}: {reason}", h.vuln_class.as_str());
                rationale_parts.push(format!("No skill for this class — {entry}"));
                unsupported.push(entry);
            } else {
                let skills = Self::skills_for_vuln_class(&h.vuln_class);
                has_hypothesis_signal = !skills.is_empty();
                for skill in skills {
                    if !selected.contains(&skill) {
                        selected.push(skill);
                        rationale_parts.push(format!("Hypothesis: {}", h.description));
                    }
                }
            }
        }

        // Endpoint-based routing
        let has_auth_endpoints = scope.discovered_endpoints.iter().any(|e| e.requires_auth);
        if has_auth_endpoints && !selected.contains(&"hunt-auth-bypass".to_string()) {
            selected.push("authentication-analysis".to_string());
            rationale_parts.push("Authenticated endpoints discovered".to_string());
        }

        let has_api_endpoints = scope.discovered_endpoints.iter().any(|e| {
            e.path
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .split('/')
                .any(|segment| {
                    let segment = segment.to_ascii_lowercase();
                    matches!(segment.as_str(), "api" | "graphql" | "rest")
                        || segment.strip_prefix('v').is_some_and(|version| {
                            !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit())
                        })
                })
        });
        if has_api_endpoints && !selected.contains(&"api-discovery".to_string()) {
            selected.push("api-discovery".to_string());
            rationale_parts.push("API endpoints discovered".to_string());
        }

        // Business-logic routing: reconstruct the invariants the observed
        // surface makes testable (price is server-side, a coupon applies once,
        // a refund happens at most once, ...) and route the family's playbook.
        // Deterministic and model-free, from [`super::business_logic`]. This is
        // what turns "business logic" from a hand-waved category into a named,
        // ordered set of tests the operator can run before deepening anything.
        let business_haystack = scope
            .discovered_endpoints
            .iter()
            .flat_map(|endpoint| {
                std::iter::once(endpoint.path.clone())
                    .chain(endpoint.request_body.clone())
                    .chain(endpoint.parameters.iter().map(|p| p.name.clone()))
            })
            .collect::<Vec<_>>()
            .join(" ");
        let business_invariants = super::business_logic::invariants_for_surface(&business_haystack);
        if !business_invariants.is_empty() {
            rationale_parts.push(format!(
                "Business invariants testable: {}",
                business_invariants
                    .iter()
                    .take(3)
                    .map(|invariant| invariant.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            for invariant in business_invariants.iter().take(2) {
                let skill = invariant.family.skill_hint().to_string();
                if !selected.contains(&skill) {
                    selected.push(skill);
                }
            }
            // The bypass family for a business invariant (price/coupon/state)
            // is a directly reachable technique, so route it too — the operator
            // gets "test this invariant" and "here is the exact bypass" in one
            // route instead of two disconnected lists.
            for invariant in business_invariants.iter().take(3) {
                for id in invariant.family.catalog_ids() {
                    let skill = format!("bypass-{id}");
                    if !selected.contains(&skill) {
                        selected.push(skill);
                    }
                }
            }
        }

        // Always include recon if surface is small (needs more discovery)
        if scope.attack_surface_size() < 5 && !selected.contains(&"passive-recon".to_string()) {
            selected.push("passive-recon".to_string());
            rationale_parts.push("Small attack surface, more recon needed".to_string());
        }

        // Count independent kinds of routing input, not the number of skills
        // generated by one input. This is a routing heuristic, not confidence
        // that a target is vulnerable.
        let has_mode_signal = scope.mode == super::scope::EngagementMode::Ctf
            || scope.mode == super::scope::EngagementMode::BugBounty;
        let has_endpoint_signal = has_auth_endpoints || has_api_endpoints;

        let signal_diversity = [
            has_mode_signal,
            has_tech_signal,
            has_hypothesis_signal,
            has_endpoint_signal,
        ]
        .iter()
        .filter(|&&x| x)
        .count();

        let confidence = if signal_diversity == 0 {
            0.1
        } else {
            0.2 + 0.15 * signal_diversity as f64
        };

        SkillRoute {
            skills: Self::canonicalize(selected),
            rationale: rationale_parts.join("; "),
            confidence,
            unsupported,
        }
    }

    /// Map a technology name to applicable skills.
    fn skills_for_technology(tech: &str) -> Vec<String> {
        let mut skills = Vec::new();
        let lower = tech.to_lowercase();
        let tokens: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        let has_token = |t: &str| tokens.contains(&t);
        let is_nextjs = has_token("nextjs") || tokens.windows(2).any(|pair| pair == ["next", "js"]);

        // API & Protocol skills
        if lower.contains("graphql") {
            skills.push("graphql".to_string());
            skills.push("graphql-introspection".to_string());
            skills.push("graphql-batch-attack".to_string());
        }
        if lower.contains("grpc") {
            skills.push("grpc".to_string());
            skills.push("grpc-reflection".to_string());
        }
        if lower.contains("websocket") || has_token("ws") {
            skills.push("websocket".to_string());
            skills.push("websocket-hijacking".to_string());
        }
        if has_token("rest")
            || has_token("api")
            || lower.contains("restful")
            || lower.contains("fastapi")
        {
            skills.push("api-security".to_string());
            skills.push("api-abuse".to_string());
            skills.push("rate-limit-bypass".to_string());
        }
        if lower.contains("soap") || lower.contains("xml-rpc") {
            skills.push("soap-security".to_string());
        }
        if lower.contains("json-rpc") || lower.contains("jsonrpc") {
            skills.push("json-rpc-security".to_string());
        }

        // Frontend skills
        if lower.contains("react")
            || is_nextjs
            || lower.contains("vue")
            || lower.contains("angular")
            || lower.contains("svelte")
            || lower.contains("ember")
        {
            skills.push("spa-analysis".to_string());
            skills.push("dom-xss".to_string());
            skills.push("prototype-pollution".to_string());
        }
        if lower.contains("webpack") || lower.contains("vite") || lower.contains("rollup") {
            skills.push("bundler-analysis".to_string());
            skills.push("source-map-leak".to_string());
        }
        if lower.contains("service-worker") || lower.contains("pwa") {
            skills.push("pwa-security".to_string());
        }

        // Defense-stack tradecraft: any fingerprint whose component matches a
        // curated bypass technique routes the direct per-technique skill, and
        // edge/proxy stacks additionally get the WAF-bypass meta-skill.
        for technique in super::bypass::for_technology(lower.as_str()) {
            skills.push(format!("bypass-{}", technique.id));
        }
        if lower.contains("cloudflare")
            || lower.contains("akamai")
            || lower.contains("imperva")
            || lower.contains("modsecurity")
            || lower.contains("aws waf")
            || lower.contains("f5")
            || lower.contains("sucuri")
            || lower.contains("waf")
        {
            skills.push("waf-bypass".to_string());
            skills.push("header-spoofing".to_string());
        }
        if lower.contains("cdn") || lower.contains("cloudfront") || lower.contains("fastly") {
            skills.push("cdn-cache-abuse".to_string());
        }

        // Backend skills
        if Self::is_nodejs_stack(tech) || has_token("node") {
            skills.push("javascript-analysis".to_string());
            skills.push("nodejs-security".to_string());
            skills.push("prototype-pollution".to_string());
            skills.push("deserialization".to_string());
        }
        if lower.contains("django") || lower.contains("flask") || lower.contains("fastapi") {
            skills.push("python-security".to_string());
            skills.push("python-deserialization".to_string());
        }
        if lower.contains("rails") || lower.contains("ruby") {
            skills.push("rails-security".to_string());
        }
        if lower.contains("laravel") || lower.contains("symfony") || lower.contains("php") {
            skills.push("php-security".to_string());
        }
        if lower.contains("spring") || lower.contains("java") || lower.contains("kotlin") {
            skills.push("java-security".to_string());
            skills.push("java-deserialization".to_string());
        }
        if lower.contains("dotnet")
            || lower.contains("csharp")
            || has_token("asp")
            || lower.contains("aspnet")
        {
            skills.push("dotnet-security".to_string());
        }
        if lower.contains("golang") || lower.contains("go-") {
            skills.push("go-security".to_string());
        }
        if lower.contains("rust") || lower.contains("actix") || lower.contains("rocket") {
            skills.push("rust-security".to_string());
        }

        // Auth & Identity skills
        if lower.contains("oauth") || lower.contains("oidc") {
            skills.push("oauth-analysis".to_string());
            skills.push("oauth-misconfiguration".to_string());
        }
        if lower.contains("jwt") {
            skills.push("jwt-analysis".to_string());
            skills.push("jwt-attack".to_string());
        }
        if lower.contains("saml") {
            skills.push("saml-analysis".to_string());
            skills.push("saml-injection".to_string());
        }
        if lower.contains("ldap")
            || has_token("ad")
            || lower.contains("active directory")
            || lower.contains("active-directory")
        {
            skills.push("ldap-security".to_string());
            skills.push("ldap-injection".to_string());
        }
        if lower.contains("kerberos") || lower.contains("ntlm") {
            skills.push("windows-auth-security".to_string());
        }
        if lower.contains("mfa") || lower.contains("2fa") || lower.contains("totp") {
            skills.push("mfa-bypass".to_string());
        }

        // Modern identity & framework surfaces (2025-26 bounty programs)
        if lower.contains("webauthn") || lower.contains("passkey") || lower.contains("fido") {
            skills.push("webauthn".to_string());
        }
        if is_nextjs {
            skills.push("nextjs".to_string());
        }
        if lower.contains("scim") {
            skills.push("saml-analysis".to_string());
        }
        if lower.contains("android") || lower.contains("ios") || has_token("mobile") {
            skills.push("mobile-security".to_string());
        }

        // Infrastructure skills
        if lower.contains("kubernetes") || lower.contains("k8s") {
            skills.push("kubernetes".to_string());
            skills.push("kubernetes-rbac".to_string());
            skills.push("kubernetes-escape".to_string());
        }
        if lower.contains("docker") || lower.contains("container") {
            skills.push("containers".to_string());
            skills.push("container-escape".to_string());
        }
        if lower.contains("serverless") || lower.contains("lambda") || lower.contains("function") {
            skills.push("serverless".to_string());
            skills.push("serverless-security".to_string());
        }
        if lower.contains("aws") || lower.contains("azure") || lower.contains("gcp") {
            skills.push("cloud".to_string());
            skills.push("cloud-misconfiguration".to_string());
            skills.push("cloud-metadata-ssrf".to_string());
        }
        if lower.contains("terraform") || lower.contains("pulumi") {
            skills.push("iac-security".to_string());
        }
        if lower.contains("nginx") || lower.contains("apache") || lower.contains("iis") {
            skills.push("web-server-security".to_string());
            skills.push("http-smuggling".to_string());
        }
        if lower.contains("http/3") || lower.contains("http3") || has_token("quic") {
            skills.push("http3-security".to_string());
        }
        if lower.contains("redis") || lower.contains("memcached") {
            skills.push("cache-security".to_string());
            skills.push("cache-poisoning".to_string());
        }
        if lower.contains("elasticsearch") || lower.contains("solr") {
            skills.push("search-engine-security".to_string());
        }
        if lower.contains("kafka") || lower.contains("rabbitmq") {
            skills.push("message-queue-security".to_string());
        }

        // Database skills
        if lower.contains("mysql") || lower.contains("postgres") || lower.contains("mariadb") {
            skills.push("sql-injection".to_string());
            skills.push("database-security".to_string());
        }
        if lower.contains("mongodb") || lower.contains("nosql") {
            skills.push("nosql-injection".to_string());
        }
        if lower.contains("cassandra") || lower.contains("dynamodb") {
            skills.push("nosql-security".to_string());
        }

        // Web3 / EVM stack routes to the dedicated security-research skill,
        // which carries its own domain references (accounting, oracles,
        // bridges, governance, exploit chaining).
        if lower.contains("solidity")
            || has_token("evm")
            || lower.contains("web3")
            || lower.contains("foundry")
            || lower.contains("hardhat")
            || lower.contains("defi")
            || lower.contains("erc20")
            || lower.contains("erc4626")
            || lower.contains("erc721")
            || lower.contains("erc1155")
            // These were a second, separate `if` that re-pushed the same skill.
            // `lower == "solidity"` is already implied by the `contains` above,
            // so tech "solidity" used to load this skill twice.
            || lower == "vyper"
            || lower == "cairo"
        {
            skills.push("web3-security-research".to_string());
        }

        // Mobile skills
        if lower.contains("android") || lower.contains("ios") || lower.contains("mobile") {
            skills.push("mobile-security".to_string());
            skills.push("mobile-api-security".to_string());
        }
        if lower.contains("react-native") || lower.contains("flutter") {
            skills.push("hybrid-app-security".to_string());
        }

        // IoT skills
        if lower.contains("iot") || lower.contains("embedded") || lower.contains("firmware") {
            skills.push("iot-security".to_string());
            skills.push("firmware-analysis".to_string());
        }

        // Network skills
        if lower.contains("tcp") || lower.contains("udp") || lower.contains("network") {
            skills.push("network-security".to_string());
        }
        if lower.contains("dns") {
            skills.push("dns-security".to_string());
            skills.push("dns-rebinding".to_string());
        }
        if lower.contains("vpn") || lower.contains("wireguard") {
            skills.push("vpn-security".to_string());
        }

        // Cryptography skills
        if lower.contains("tls") || lower.contains("ssl") {
            skills.push("tls-security".to_string());
            skills.push("certificate-analysis".to_string());
        }
        if lower.contains("crypto") || lower.contains("encryption") {
            skills.push("cryptography".to_string());
            skills.push("crypto-attack".to_string());
        }

        // Several independent conditions above can match the same technology
        // and push the same skill, and the caller concatenates this list with
        // the vuln-class list. Deduping here keeps order (priority signal)
        // while dropping the repeats.
        let mut seen = std::collections::HashSet::new();
        skills.retain(|skill| seen.insert(skill.clone()));
        skills
    }

    /// Map a vulnerability class to applicable skills.
    fn skills_for_vuln_class(vuln_class: &VulnerabilityClass) -> Vec<String> {
        match vuln_class {
            VulnerabilityClass::Xss | VulnerabilityClass::DomXss => {
                vec!["xss".to_string(), "dom-xss".to_string()]
            }
            VulnerabilityClass::SqlInjection => vec!["sqli".to_string()],
            VulnerabilityClass::NoSqlInjection => vec!["nosqli".to_string()],
            VulnerabilityClass::Ssrf | VulnerabilityClass::ServerSideRequestForgery => {
                vec!["ssrf".to_string()]
            }
            VulnerabilityClass::IdorBola | VulnerabilityClass::InsecureDirectObjectReference => {
                vec!["idor".to_string()]
            }
            VulnerabilityClass::CommandInjection => vec!["command-injection".to_string()],
            VulnerabilityClass::Ssti | VulnerabilityClass::TemplateInjection => {
                vec!["ssti".to_string()]
            }
            VulnerabilityClass::Xxe => vec!["xxe".to_string()],
            VulnerabilityClass::Lfi | VulnerabilityClass::PathTraversal => vec!["lfi".to_string()],
            VulnerabilityClass::Csrf | VulnerabilityClass::ClientSideRequestForgery => {
                vec!["csrf".to_string()]
            }
            VulnerabilityClass::CorsMisconfiguration => vec!["cors".to_string()],
            VulnerabilityClass::OpenRedirect => vec!["open-redirect".to_string()],
            VulnerabilityClass::AuthenticationBypass => vec!["authentication-analysis".to_string()],
            VulnerabilityClass::MfaBypass => vec!["mfa-analysis".to_string()],
            VulnerabilityClass::Bfla => vec!["bfla".to_string()],
            VulnerabilityClass::RaceCondition
            | VulnerabilityClass::SessionRaceCondition
            | VulnerabilityClass::RaceConditionFile => vec!["race-condition".to_string()],
            VulnerabilityClass::BusinessLogicFlaw => vec!["business-logic".to_string()],
            VulnerabilityClass::FileUpload => vec!["file-upload".to_string()],
            VulnerabilityClass::InsecureDeserialization => vec!["deserialization".to_string()],
            VulnerabilityClass::Clickjacking => vec!["clickjacking".to_string()],
            VulnerabilityClass::SessionFixation => vec!["session-fixation".to_string()],
            VulnerabilityClass::WeakPasswordPolicy => vec!["authentication-analysis".to_string()],
            VulnerabilityClass::PrivilegeEscalation => vec!["privilege-escalation".to_string()],
            VulnerabilityClass::CrossTenantAccess => vec!["cross-tenant-access".to_string()],
            VulnerabilityClass::PaymentManipulation => vec!["payment-manipulation".to_string()],
            VulnerabilityClass::WorkflowBypass => vec!["workflow-bypass".to_string()],
            VulnerabilityClass::InformationDisclosure => {
                vec!["information-disclosure".to_string()]
            }
            VulnerabilityClass::SensitiveDataExposure
            | VulnerabilityClass::ExcessiveDataExposure => {
                vec!["sensitive-data-exposure".to_string()]
            }
            VulnerabilityClass::Misconfiguration | VulnerabilityClass::SecurityMisconfiguration => {
                vec!["security-misconfiguration".to_string()]
            }
            VulnerabilityClass::CryptographicWeakness | VulnerabilityClass::WeakCryptography => {
                vec!["crypto-analysis".to_string()]
            }
            VulnerabilityClass::InsecureStorage => vec!["secret-analysis".to_string()],
            VulnerabilityClass::LdapInjection | VulnerabilityClass::LdapInjectionAdvanced => {
                vec!["ldap-injection".to_string()]
            }
            // Modern vulnerability classes
            VulnerabilityClass::PrototypePollution => vec!["prototype-pollution".to_string()],
            VulnerabilityClass::GraphQlInjection => vec!["graphql".to_string()],
            VulnerabilityClass::JwtAttack => {
                vec!["jwt-analysis".to_string(), "jwt-attack".to_string()]
            }
            VulnerabilityClass::WebsocketHijacking => {
                vec!["websocket".to_string(), "websocket-hijacking".to_string()]
            }
            VulnerabilityClass::SubdomainTakeover => vec!["subdomain-takeover".to_string()],
            VulnerabilityClass::CachePoisoning => vec!["cache-poisoning".to_string()],
            VulnerabilityClass::HttpRequestSmuggling => vec!["http-smuggling".to_string()],
            VulnerabilityClass::OAuthMisconfiguration => vec![
                "oauth-analysis".to_string(),
                "oauth-misconfiguration".to_string(),
            ],
            VulnerabilityClass::SamlInjection => vec!["saml-analysis".to_string()],
            // Unsupported for web targets (see web_unsupported_reason):
            // no skill is emitted, and route() surfaces the gap instead
            // of letting an unresolvable or unrelated skill stand in.
            VulnerabilityClass::EsiInjection => vec![],
            VulnerabilityClass::HttpResponseSplitting => {
                vec!["http-response-splitting".to_string()]
            }
            VulnerabilityClass::MassAssignment => vec!["mass-assignment".to_string()],
            VulnerabilityClass::DOMClobbering => vec!["dom-clobbering".to_string()],
            VulnerabilityClass::PostMessageVulnerability => vec!["post-message".to_string()],
            VulnerabilityClass::WebCacheDeception => vec!["web-cache-deception".to_string()],
            VulnerabilityClass::HostHeaderInjection => vec!["host-header-injection".to_string()],
            VulnerabilityClass::PasswordResetPoisoning => {
                vec!["password-reset-poisoning".to_string()]
            }
            VulnerabilityClass::EmailHeaderInjection => vec!["email-header-injection".to_string()],
            VulnerabilityClass::UnicodeNormalization => vec![],
            VulnerabilityClass::BufferOverflow => vec![],
            VulnerabilityClass::IntegerOverflow => vec![],
            VulnerabilityClass::FormatString => vec![],
            VulnerabilityClass::UseAfterFree => vec![],
            VulnerabilityClass::DoubleFree => vec![],
            VulnerabilityClass::SymlinkAttack => vec!["symlink-attack".to_string()],
            VulnerabilityClass::HardcodedCredentials => vec!["hardcoded-credentials".to_string()],
            VulnerabilityClass::InsufficientLogging => vec!["insufficient-logging".to_string()],
            VulnerabilityClass::ImproperInputValidation => vec!["input-validation".to_string()],
            VulnerabilityClass::MissingAuthorization => vec!["missing-authorization".to_string()],
            VulnerabilityClass::BrokenAccessControl => vec!["broken-access-control".to_string()],
            VulnerabilityClass::VulnerableComponents => vec!["vulnerable-components".to_string()],
            VulnerabilityClass::InsufficientMonitoring => {
                vec!["insufficient-monitoring".to_string()]
            }
            // AI / MCP / supply-chain / platform surface classes.
            VulnerabilityClass::ExposedLlmEndpoint
            | VulnerabilityClass::LlmPromptInjection
            | VulnerabilityClass::LlmQuotaAbuse
            | VulnerabilityClass::AgentSessionHijack => vec!["llm-injection".to_string()],
            VulnerabilityClass::McpServerTrust | VulnerabilityClass::McpToolPoisoning => {
                vec!["mcp-security".to_string()]
            }
            VulnerabilityClass::AiFeatureAuthorization | VulnerabilityClass::RagDataLeakage => {
                vec!["llm-redteam".to_string()]
            }
            VulnerabilityClass::ModelDatasetSupplyChain => vec!["supply-chain".to_string()],
            VulnerabilityClass::CicdWorkflowInjection => vec!["cicd-security".to_string()],
            VulnerabilityClass::CredentialExposure => vec!["secret-analysis".to_string()],
            VulnerabilityClass::HelpdeskRecoveryResistance => {
                vec!["authentication-analysis".to_string()]
            }
            VulnerabilityClass::ApiAbuse => vec!["api-abuse".to_string()],
            VulnerabilityClass::RateLimitBypass => vec!["rate-limit-bypass".to_string()],
            VulnerabilityClass::PaginationAbuse => vec!["pagination-abuse".to_string()],
            VulnerabilityClass::FilterBypass => vec!["filter-bypass".to_string()],
            VulnerabilityClass::EncodingBypass => vec!["encoding-bypass".to_string()],
            VulnerabilityClass::WafBypass => vec!["waf-bypass".to_string()],
            VulnerabilityClass::Custom(custom) => {
                let mut skills = vec!["source-code-audit".to_string()];
                // Web3 hypotheses arrive as Custom("reentrancy ...") etc.
                // because VulnerabilityClass has no native EVM variants.
                // Without this, hypothesis-based routing could never select
                // the web3 skill — only technology routing could.
                let lower = custom.to_lowercase();
                const WEB3_KEYWORDS: &[&str] = &[
                    "reentrancy",
                    "reentrance",
                    "oracle",
                    "flash",
                    "vault",
                    "erc4626",
                    "erc20",
                    "erc721",
                    "erc1155",
                    "amm",
                    "uniswap",
                    "lending",
                    "borrow",
                    "collateral",
                    "liquidat",
                    "bridge",
                    "governance",
                    "permit",
                    "eip-712",
                    "eip712",
                    "signature",
                    "replay",
                    "proxy",
                    "uups",
                    "beacon",
                    "diamond",
                    "delegatecall",
                    "solidity",
                    "evm",
                    "defi",
                    "mev",
                    "slippage",
                    "share",
                    "inflation",
                    "donation",
                    "erc",
                    "token",
                    "nft",
                    "dex",
                    "yield",
                    "staking",
                    "farming",
                ];
                if WEB3_KEYWORDS.iter().any(|k| lower.contains(k))
                    && !skills.contains(&"web3-security-research".to_string())
                {
                    skills.push("web3-security-research".to_string());
                }
                skills
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nextjs_and_nodejs_fingerprints_route_to_the_security_skill() {
        for technology in [
            "Next.js 16",
            "NextJS",
            "Node.js",
            "NodeJS",
            "Express.js",
            "Fastify",
            "Koa",
            "Nest.js",
        ] {
            assert!(
                SkillRouter::skills_for_technology(technology)
                    .iter()
                    .any(|skill| skill == "nodejs-security"),
                "{technology}"
            );
        }
        for technology in ["Nextcloud", "nodepool", "React"] {
            assert!(
                !SkillRouter::skills_for_technology(technology)
                    .iter()
                    .any(|skill| skill == "nodejs-security")
            );
        }
    }

    #[test]
    fn router_selects_recon_for_small_surface() {
        let scope = LiveScope::new(
            super::super::scope::EngagementMode::BugBounty,
            "test-target".into(),
        );
        let route = SkillRouter::route(&scope, None);
        assert!(route.skills.contains(&"recon".to_string()));
    }

    #[test]
    fn routing_confidence_counts_signal_types_not_generated_skills() {
        use super::super::scope::{EngagementMode, TechCategory, TechnologyFingerprint};

        let mut scope = LiveScope::new(EngagementMode::BugBounty, "target".into());
        let baseline = SkillRouter::route(&scope, None).confidence;
        scope
            .discovered_endpoints
            .push(super::super::scope::DiscoveredEndpoint {
                path: "/ordinary-page".into(),
                ..Default::default()
            });
        assert_eq!(SkillRouter::route(&scope, None).confidence, baseline);

        let fingerprint = |name: &str| TechnologyFingerprint {
            name: name.into(),
            version: None,
            category: TechCategory::Framework,
            confidence: 1.0,
            evidence: "fixture".into(),
        };
        scope.technologies.push(fingerprint("graphql"));
        let graphql = SkillRouter::route(&scope, None).confidence;
        scope.technologies.push(fingerprint("react"));
        assert_eq!(SkillRouter::route(&scope, None).confidence, graphql);
        assert!(graphql > baseline);
    }

    #[test]
    fn router_selects_ctf_skill_for_ctf_mode() {
        let scope = LiveScope::new(
            super::super::scope::EngagementMode::Ctf,
            "test-target".into(),
        );
        let route = SkillRouter::route(&scope, None);
        assert!(route.skills.contains(&"ctf".to_string()));
    }

    #[test]
    fn router_selects_xss_skill_for_xss_hypothesis() {
        let scope = LiveScope::new(
            super::super::scope::EngagementMode::BugBounty,
            "test-target".into(),
        );
        let h = Hypothesis::new(
            "h1".into(),
            "Reflected XSS".into(),
            VulnerabilityClass::Xss,
            "/search".into(),
            "input reflected".into(),
        );
        let route = SkillRouter::route(&scope, Some(&h));
        assert!(route.skills.contains(&"hunt-xss".to_string()));
    }

    #[test]
    fn router_selects_api_for_api_endpoints() {
        let mut scope = LiveScope::new(
            super::super::scope::EngagementMode::BugBounty,
            "test-target".into(),
        );
        scope.add_endpoint(super::super::scope::DiscoveredEndpoint {
            url: "https://test-target/api/users".into(),
            method: "GET".into(),
            path: "/api/users".into(),
            parameters: vec![],
            status_code: Some(200),
            content_type: None,
            requires_auth: true,
            discovered_by: "recon".into(),
            noise_level: super::super::noise::NoiseLevel::Moderate,
            ..Default::default()
        });
        let route = SkillRouter::route(&scope, None);
        assert!(route.skills.contains(&"hunt-api".to_string()));
        assert!(route.skills.contains(&"hunt-auth-bypass".to_string()));
    }

    #[test]
    fn skills_for_technology_covers_graphql() {
        let skills = SkillRouter::skills_for_technology("graphql");
        assert!(skills.contains(&"graphql".to_string()));
    }

    #[test]
    fn technology_routes_match_words_instead_of_unrelated_substrings() {
        for tech in [
            "Cloudflare",
            "Headless Chrome",
            "Elasticsearch",
            "Raspberry Pi",
        ] {
            let skills = SkillRouter::skills_for_technology(tech);
            assert!(!skills.contains(&"ldap-security".to_string()), "{tech}");
            assert!(!skills.contains(&"api-security".to_string()), "{tech}");
            assert!(!skills.contains(&"dotnet-security".to_string()), "{tech}");
        }
        for (tech, expected) in [
            ("Active Directory", "ldap-security"),
            ("AD", "ldap-security"),
            ("FastAPI", "api-security"),
            ("ASP.NET", "dotnet-security"),
        ] {
            assert!(
                SkillRouter::skills_for_technology(tech).contains(&expected.to_string()),
                "{tech}"
            );
        }
    }

    #[test]
    fn api_detection_uses_path_segments() {
        for (path, expected) in [
            ("/v3", true),
            ("/api/users", true),
            ("/graphql?x=1", true),
            ("/apiculture", false),
            ("/restaurant", false),
            ("/v3beta", false),
        ] {
            let mut scope = LiveScope::new(
                super::super::scope::EngagementMode::BugBounty,
                "target".into(),
            );
            scope
                .discovered_endpoints
                .push(super::super::scope::DiscoveredEndpoint {
                    path: path.into(),
                    ..Default::default()
                });
            assert_eq!(
                SkillRouter::route(&scope, None)
                    .skills
                    .contains(&"hunt-api".to_string()),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn skills_for_vuln_class_maps_correctly() {
        let skills = SkillRouter::skills_for_vuln_class(&VulnerabilityClass::Ssrf);
        assert!(skills.contains(&"ssrf".to_string()));
    }

    #[test]
    fn unsupported_web_classes_emit_no_skill_and_carry_a_reason() {
        for class in [
            VulnerabilityClass::BufferOverflow,
            VulnerabilityClass::IntegerOverflow,
            VulnerabilityClass::FormatString,
            VulnerabilityClass::UseAfterFree,
            VulnerabilityClass::DoubleFree,
            VulnerabilityClass::EsiInjection,
            VulnerabilityClass::UnicodeNormalization,
        ] {
            assert!(
                SkillRouter::skills_for_vuln_class(&class).is_empty(),
                "{class:?} must not emit a skill id"
            );
            assert!(
                web_unsupported_reason(&class).is_some(),
                "{class:?} must carry an unsupported reason"
            );
            // And the id must not canonicalize onto an unrelated skill
            // (the old buffer-overflow -> hunt-memory collision).
            let slug = class.as_str().replace('_', "-");
            assert_ne!(canonical_skill_id(&slug), "hunt-memory");
        }
        // A supported class has no unsupported reason.
        assert!(web_unsupported_reason(&VulnerabilityClass::SqlInjection).is_none());
    }

    #[test]
    fn new_class_skills_canonicalize_to_their_hunt_keys() {
        for (class, key) in [
            (
                VulnerabilityClass::CommandInjection,
                "hunt-command-injection",
            ),
            (
                VulnerabilityClass::PrivilegeEscalation,
                "hunt-privilege-escalation",
            ),
            (
                VulnerabilityClass::InformationDisclosure,
                "hunt-information-disclosure",
            ),
            (
                VulnerabilityClass::SensitiveDataExposure,
                "hunt-sensitive-data-exposure",
            ),
            (
                VulnerabilityClass::Misconfiguration,
                "hunt-misconfiguration",
            ),
            (VulnerabilityClass::SessionFixation, "hunt-session"),
            (VulnerabilityClass::CryptographicWeakness, "hunt-crypto"),
            (VulnerabilityClass::WeakCryptography, "hunt-crypto"),
        ] {
            let ids = SkillRouter::skills_for_vuln_class(&class);
            assert_eq!(ids.len(), 1, "{class:?}");
            assert_eq!(canonical_skill_id(&ids[0]), key, "{class:?}");
        }
    }

    #[test]
    fn custom_web3_hypothesis_routes_to_web3_skill() {
        for label in [
            "ERC4626 donation inflation",
            "oracle manipulation",
            "bridge overmint",
            "governance takeover",
            "reentrancy with value extraction",
        ] {
            let skills =
                SkillRouter::skills_for_vuln_class(&VulnerabilityClass::Custom(label.into()));
            assert!(
                skills.contains(&"web3-security-research".to_string()),
                "hypothesis '{label}' should route to web3-security-research"
            );
        }
        let skills =
            SkillRouter::skills_for_vuln_class(&VulnerabilityClass::Custom("reflected xss".into()));
        assert!(!skills.contains(&"web3-security-research".to_string()));
    }

    #[test]
    fn router_selects_web3_skill_for_solidity_stack() {
        for tech in ["solidity", "evm", "foundry", "erc4626-vault"] {
            let skills = SkillRouter::skills_for_technology(tech);
            assert!(
                skills.contains(&"web3-security-research".to_string()),
                "tech '{tech}' should route to web3-security-research"
            );
        }
        let skills = SkillRouter::skills_for_technology("react");
        assert!(!skills.contains(&"web3-security-research".to_string()));
    }

    #[test]
    fn canonical_skill_ids_resolve_to_bundled_keys() {
        // Every id the generators emit for a class with a bundled skill must
        // canonicalize to a key that exists in bundled_skills.json (top-level
        // names + bugbounty reference keys). This list mirrors the manifest;
        // skill.rs asserts the same keys are embedded.
        const BUNDLED_KEYS: &[&str] = &[
            "bugbounty",
            "recon",
            "recon-js",
            "recon-deep",
            "hunt-xss",
            "hunt-sqli",
            "hunt-nosql",
            "hunt-ssrf",
            "hunt-ssrf-advanced",
            "hunt-idor",
            "hunt-ssti",
            "hunt-xxe",
            "hunt-path-traversal",
            "hunt-csrf",
            "hunt-cors",
            "hunt-open-redirect",
            "hunt-auth-bypass",
            "hunt-mfa",
            "hunt-api",
            "hunt-race",
            "hunt-business-logic",
            "cross-feature-workflows",
            "hunt-upload",
            "hunt-deserialization",
            "hunt-headers",
            "hunt-apikey-leak",
            "hunt-prototype-pollution",
            "hunt-graphql",
            "hunt-jwt",
            "hunt-websocket",
            "hunt-subdomain-takeover",
            "hunt-cache-poisoning",
            "hunt-desync",
            "hunt-http3",
            "code-audit",
            "crypto-audit",
            "finding-validation",
            "hunt-oauth",
            "hunt-saml-sso",
            "hunt-crlf",
            "hunt-account-recovery",
            "hunt-memory",
            "supply-chain",
            "findings-lifecycle",
            "hunt-realtime",
            "advanced-techniques",
            "waf-encoding-bypass",
            "network-cloud-triage",
            "cloud-config",
            "hunt-passkeys",
            "hunt-nextjs",
            "hunt-mobile-api",
            "nodejs-security",
            "web3-security-research",
            "web3-audit",
            "ctf",
            "hunt-otp",
            "hunt-storage",
            "hunt-cspt",
            "hunt-command-injection",
            "hunt-privilege-escalation",
            "hunt-information-disclosure",
            "hunt-sensitive-data-exposure",
            "hunt-misconfiguration",
            "hunt-session",
            "hunt-crypto",
            "llm-redteam",
            "llm-injection",
            "severity-engine",
            "report",
            "scope",
            "runbook",
            "orchestrate",
            "tool-doctor",
            "evidence-locker",
            "knowledge-broker",
            "hunting-intelligence",
            "investigation-control",
            "experiment-design",
            "researcher-reasoning",
            "reasoning-cases",
            "current-research",
            "real-world-validation",
            "manual-blackbox",
            "control-verification",
            "chain-reasoning",
            "credential-attack",
            "client-reverse",
            "security-arsenal",
            "pentest-ops",
            "redteam-ops",
            "modern-2026-surfaces",
            "writeup-corpus",
            "hunt-deserialization",
        ];
        for class in [
            VulnerabilityClass::Xss,
            VulnerabilityClass::SqlInjection,
            VulnerabilityClass::NoSqlInjection,
            VulnerabilityClass::Ssrf,
            VulnerabilityClass::IdorBola,
            VulnerabilityClass::Ssti,
            VulnerabilityClass::Xxe,
            VulnerabilityClass::PathTraversal,
            VulnerabilityClass::Csrf,
            VulnerabilityClass::CorsMisconfiguration,
            VulnerabilityClass::OpenRedirect,
            VulnerabilityClass::MfaBypass,
            VulnerabilityClass::RaceCondition,
            VulnerabilityClass::BusinessLogicFlaw,
            VulnerabilityClass::FileUpload,
            VulnerabilityClass::InsecureDeserialization,
            VulnerabilityClass::GraphQlInjection,
            VulnerabilityClass::JwtAttack,
            VulnerabilityClass::WebsocketHijacking,
            VulnerabilityClass::SubdomainTakeover,
            VulnerabilityClass::CachePoisoning,
            VulnerabilityClass::HttpRequestSmuggling,
            VulnerabilityClass::OAuthMisconfiguration,
            VulnerabilityClass::SamlInjection,
            VulnerabilityClass::PasswordResetPoisoning,
            VulnerabilityClass::CommandInjection,
            VulnerabilityClass::PrivilegeEscalation,
            VulnerabilityClass::InformationDisclosure,
            VulnerabilityClass::SensitiveDataExposure,
            VulnerabilityClass::Misconfiguration,
            VulnerabilityClass::SessionFixation,
            VulnerabilityClass::CryptographicWeakness,
            VulnerabilityClass::PrototypePollution,
        ] {
            for id in SkillRouter::skills_for_vuln_class(&class) {
                let canonical = canonical_skill_id(&id);
                assert!(
                    BUNDLED_KEYS.contains(&canonical),
                    "class {class:?} emits '{id}' -> '{canonical}', not a bundled key"
                );
            }
        }
        for bypass in [
            "bypass-clte_smuggle",
            "bypass-cache_deception",
            "bypass-jwt_alg_confusion",
            "bypass-spoof_url_rewrite",
        ] {
            assert!(
                BUNDLED_KEYS.contains(&canonical_skill_id(bypass)),
                "{bypass}"
            );
        }
    }

    #[test]
    fn technology_router_ids_resolve_to_bundled_keys() {
        // The technology router emitted ids (dns-rebinding, tls-security,
        // java-security, …) that canonicalized to nothing and were loaded
        // as silent no-ops. Every id it can emit must land on a bundled
        // key after canonicalization.
        const BUNDLED_KEYS: &[&str] = &[
            "bugbounty",
            "recon",
            "recon-js",
            "recon-deep",
            "hunt-xss",
            "hunt-sqli",
            "hunt-nosql",
            "hunt-ssrf",
            "hunt-ssrf-advanced",
            "hunt-idor",
            "hunt-ssti",
            "hunt-xxe",
            "hunt-path-traversal",
            "hunt-csrf",
            "hunt-cors",
            "hunt-open-redirect",
            "hunt-auth-bypass",
            "hunt-mfa",
            "hunt-api",
            "hunt-race",
            "hunt-business-logic",
            "cross-feature-workflows",
            "hunt-upload",
            "hunt-deserialization",
            "hunt-headers",
            "hunt-apikey-leak",
            "hunt-prototype-pollution",
            "hunt-graphql",
            "hunt-jwt",
            "hunt-websocket",
            "hunt-subdomain-takeover",
            "hunt-cache-poisoning",
            "hunt-desync",
            "hunt-http3",
            "hunt-oauth",
            "hunt-saml-sso",
            "hunt-crlf",
            "hunt-account-recovery",
            "hunt-memory",
            "supply-chain",
            "findings-lifecycle",
            "hunt-realtime",
            "advanced-techniques",
            "waf-encoding-bypass",
            "network-cloud-triage",
            "cloud-config",
            "hunt-passkeys",
            "hunt-nextjs",
            "hunt-mobile-api",
            "client-reverse",
            "code-audit",
            "crypto-audit",
            "ctf",
            "nodejs-security",
            "web3-security-research",
        ];
        for tech in [
            "graphql",
            "grpc",
            "websockets",
            "rest api",
            "soap",
            "json-rpc",
            "react",
            "nextjs",
            "java spring",
            "php laravel",
            "python django",
            "go gin",
            "rust actix",
            ".net core",
            "ruby on rails",
            "dns",
            "tls",
            "vpn",
            "iot",
            "firmware",
            "mobile",
            "network",
            "cryptography",
            "source code",
            "certificate",
            "http/3 quic",
            "nginx",
            "aws",
            "mysql",
            "mongodb",
            "redis",
            "elasticsearch",
            "kafka",
            "kubernetes",
            "webauthn",
        ] {
            for id in SkillRouter::skills_for_technology(tech) {
                let canonical = canonical_skill_id(&id);
                assert!(
                    BUNDLED_KEYS.contains(&canonical),
                    "tech '{tech}' emits '{id}' -> '{canonical}', not a bundled key"
                );
            }
        }
    }

    #[test]
    fn route_emits_only_canonical_ids_for_known_classes() {
        let scope = LiveScope::new(
            super::super::scope::EngagementMode::BugBounty,
            "test-target".into(),
        );
        let h = Hypothesis::new(
            "h2".into(),
            "SSRF via webhook".into(),
            VulnerabilityClass::Ssrf,
            "/webhook".into(),
            "server fetches attacker URL".into(),
        );
        let route = SkillRouter::route(&scope, Some(&h));
        assert!(route.skills.contains(&"hunt-ssrf".to_string()));
        assert!(!route.skills.contains(&"ssrf".to_string()));
    }
}
