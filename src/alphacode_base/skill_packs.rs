//! Knowledge-pack engine: a static, searchable catalog of class-specific
//! methodology packs (vulnerability classes and coding disciplines).
//!
//! Each pack is a compact index card — aliases, surface signals, surfaces,
//! the proof bar, false positives to kill first, severity calibration, and
//! likely chains — plus pointers to the full reference body shipped inside
//! its parent skill. The catalog itself carries no long-form prose: callers
//! rank packs against a task with [`search_packs`], embed a bounded
//! shortlist with [`pack_brief`], and load the full pack on demand through
//! [`KnowledgePack::load_instruction`]. Keeping the index in code (rather
//! than in markdown) makes ranking deterministic, testable, and cheap: no
//! I/O, no allocation beyond the hit list, and identical output for
//! identical input, so prompt sections built from it stay cache-stable.

use std::collections::BTreeSet;

/// Which family a knowledge pack belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackKind {
    /// A vulnerability class hunted under the `bugbounty` parent skill.
    Vulnerability,
    /// A language or engineering discipline under `coding-playbooks`.
    Coding,
}

/// One knowledge pack: an index card plus load pointers into its parent
/// skill's reference bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnowledgePack {
    /// Stable kebab-case identifier, unique across the whole catalog
    /// (e.g. `idor`, `business-logic`, `api-contracts`).
    pub id: &'static str,
    /// Human-readable title (e.g. `Insecure Direct Object Reference`).
    pub title: &'static str,
    /// Vulnerability class or coding discipline.
    pub kind: PackKind,
    /// Parent skill that ships this pack's reference body
    /// (`bugbounty` or `coding-playbooks`).
    pub parent_skill: &'static str,
    /// Reference name of the pack body inside the parent skill:
    /// `pack-<id>` for vulnerability packs, the bare id for coding packs.
    pub reference: &'static str,
    /// Optional long-form hunt playbook reference in the same parent skill
    /// (vulnerability packs only).
    pub playbook_reference: Option<&'static str>,
    /// Alternate names operators and writeups use for this class. Unique
    /// across the catalog and disjoint from every pack id, so an alias
    /// always resolves to exactly one pack.
    pub aliases: &'static [&'static str],
    /// Short surface signals: phrases whose presence in a task or in
    /// observed traffic suggests this pack applies.
    pub signals: &'static [&'static str],
    /// Concrete places to look: endpoints, features, and code shapes where
    /// this class actually lives.
    pub surfaces: &'static [&'static str],
    /// The proof bar: exact artifacts a confirmed result must carry. For
    /// coding packs this is the verification gate a change must pass.
    pub proof: &'static str,
    /// False positives to kill before claiming anything.
    pub false_positives: &'static str,
    /// Severity calibration: what makes this class critical, medium, or
    /// merely informational in context.
    pub severity: &'static str,
    /// Productive chains into neighbouring classes or follow-on impact.
    pub chains: &'static str,
}

impl KnowledgePack {
    /// Instruction that loads this pack's full reference body, in the
    /// `skill_manage` calling convention used across the prompt surface.
    pub fn load_instruction(&self) -> String {
        format!(
            "skill_manage action=read, name=\"{}\", reference=\"{}\"",
            self.parent_skill, self.reference
        )
    }

    /// Instruction that loads the long-form hunt playbook, when this pack
    /// has one.
    pub fn playbook_load_instruction(&self) -> Option<String> {
        self.playbook_reference.map(|reference| {
            format!(
                "skill_manage action=read, name=\"{}\", reference=\"{}\"",
                self.parent_skill, reference
            )
        })
    }
}

/// One ranked search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackHit {
    /// The matched pack.
    pub pack: &'static KnowledgePack,
    /// Deterministic relevance score (see [`search_packs`]).
    pub score: u32,
    /// Why this pack matched, strongest reason first
    /// (e.g. `alias "bola"`, `signal "webhook"`, `tokens: invoice, tenant`).
    pub matched_on: String,
}

/// Every pack in the catalog, vulnerability packs first, then coding packs,
/// each in catalog order.
pub fn all_packs() -> Vec<&'static KnowledgePack> {
    VULNERABILITY_PACKS
        .iter()
        .chain(CODING_PACKS.iter())
        .collect()
}

/// Look a pack up by id or alias, folding case, underscores, hyphens, and
/// spaces (`"Business Logic"`, `"business_logic"`, and `"BOLA"` all
/// resolve). The reference name (`pack-ssrf`) resolves too.
pub fn pack_by_id(id: &str) -> Option<&'static KnowledgePack> {
    let wanted = compact(id);
    if wanted.is_empty() {
        return None;
    }
    all_packs().into_iter().find(|pack| {
        compact(pack.id) == wanted
            || compact(pack.reference) == wanted
            || pack.aliases.iter().any(|alias| compact(alias) == wanted)
    })
}

/// Rank packs against a free-text query (a task description, observed
/// traffic notes, or both).
///
/// Scoring, strongest first:
/// - **100** — the whole query is exactly a pack id or alias;
/// - **60** — a pack id, alias, or title is named inside the query;
/// - **25 per signal** — a surface-signal phrase appears in the query;
/// - **2 per token** — distinct query tokens overlapping the pack's id,
///   title, aliases, signals, and surfaces.
///
/// Hits with a zero score are omitted. Ordering is deterministic: score
/// descending, then pack id ascending. At most `limit` hits are returned.
pub fn search_packs(query: &str, limit: usize) -> Vec<PackHit> {
    if limit == 0 {
        return Vec::new();
    }
    let folded_query = fold(query);
    if folded_query.is_empty() {
        return Vec::new();
    }
    let padded_query = format!(" {folded_query} ");
    let compact_query = compact(query);
    let query_tokens = query_tokens(&folded_query);

    let mut hits: Vec<PackHit> = Vec::new();
    for pack in all_packs() {
        let mut score: u32 = 0;
        let mut reasons: Vec<String> = Vec::new();

        // Exact id/alias: the operator named the class and nothing else.
        let exact = std::iter::once(pack.id)
            .chain(pack.aliases.iter().copied())
            .find(|name| compact(name) == compact_query);
        if let Some(name) = exact {
            score += 100;
            reasons.push(if name == pack.id {
                format!("id \"{name}\"")
            } else {
                format!("alias \"{name}\"")
            });
        } else if let Some(name) = named_in(pack, &padded_query) {
            // Named inside a longer task: still a deliberate mention.
            score += 60;
            reasons.push(if name == pack.id {
                format!("id \"{name}\"")
            } else if pack.aliases.contains(&name) {
                format!("alias \"{name}\"")
            } else {
                format!("title \"{name}\"")
            });
        }

        // Surface signals observed in the task/traffic text.
        for signal in pack.signals {
            if contains_phrase(&padded_query, signal) {
                score += 25;
                reasons.push(format!("signal \"{signal}\""));
            }
        }

        // Weak token overlap over the pack's descriptive fields.
        let pack_tokens = pack_tokens(pack);
        let overlapping: Vec<&str> = query_tokens
            .iter()
            .filter(|token| pack_tokens.contains(token.as_str()))
            .map(String::as_str)
            .collect();
        if !overlapping.is_empty() {
            score += 2 * overlapping.len() as u32;
            reasons.push(format!("tokens: {}", overlapping.join(", ")));
        }

        if score > 0 {
            hits.push(PackHit {
                pack,
                score,
                matched_on: reasons.join("; "),
            });
        }
    }

    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.pack.id.cmp(b.pack.id)));
    hits.truncate(limit);
    hits
}

/// Bounded shortlist brief for a task: the top packs for
/// `task` + `observed`, each with its surfaces, proof bar, false-positive
/// guards, severity calibration, chains, and load instructions (pack body
/// plus long-form playbook when one exists).
///
/// Returns an empty string when nothing matches, `limit` is zero, or
/// `byte_budget` is zero. The result never exceeds `byte_budget` bytes;
/// entries are dropped whole from the tail, and a single entry larger than
/// the whole budget is truncated on a char boundary rather than emitted
/// over budget.
pub fn pack_brief(task: &str, observed: &str, limit: usize, byte_budget: usize) -> String {
    if limit == 0 || byte_budget == 0 {
        return String::new();
    }
    let hits = search_packs(&format!("{task} {observed}"), limit);
    if hits.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Knowledge packs for this task\n\n");
    if out.len() > byte_budget {
        return truncate_to_budget(out, byte_budget);
    }
    for hit in &hits {
        let pack = hit.pack;
        let entry = format!(
            "- **{}** (`{}`, matched: {}) — surfaces: {}. Proof bar: {} \
             Kill these false positives first: {} Severity: {} Chains: {} \
             Load full pack: {}.{}\n",
            pack.title,
            pack.id,
            hit.matched_on,
            pack.surfaces.join("; "),
            pack.proof,
            pack.false_positives,
            pack.severity,
            pack.chains,
            pack.load_instruction(),
            pack.playbook_load_instruction()
                .map(|instruction| format!(" Long-form playbook: {instruction}."))
                .unwrap_or_default(),
        );
        if out.len() + entry.len() > byte_budget {
            if out.lines().count() > 2 {
                // At least one full entry is in; drop the rest whole.
                break;
            }
            // First entry alone exceeds the budget: emit it truncated.
            out.push_str(&entry);
            return truncate_to_budget(out, byte_budget);
        }
        out.push_str(&entry);
    }
    out
}

/// Truncate to at most `byte_budget` bytes on a char boundary.
fn truncate_to_budget(mut text: String, byte_budget: usize) -> String {
    if text.len() <= byte_budget {
        return text;
    }
    let mut end = byte_budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// Fold text for matching: lowercase, every non-alphanumeric run becomes a
/// single space, ends trimmed. `__proto__` folds to `proto`, `$where` to
/// `where`, `business_logic` to `business logic`.
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_was_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_was_space = false;
        } else if !last_was_space {
            out.push(' ');
            last_was_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Folded text with spaces removed, for id/alias equality across
/// case/underscore/hyphen/space spellings.
fn compact(text: &str) -> String {
    fold(text).chars().filter(|ch| *ch != ' ').collect()
}

/// True when `phrase` appears in the space-padded folded query on word
/// boundaries, so `api` does not match inside `capital`.
fn contains_phrase(padded_folded_query: &str, phrase: &str) -> bool {
    let folded = fold(phrase);
    !folded.is_empty() && padded_folded_query.contains(&format!(" {folded} "))
}

/// The longest id/alias/title of `pack` named inside the query, if any.
/// Longest wins so `business logic` reports itself rather than a shorter
/// overlapping alias.
fn named_in(pack: &'static KnowledgePack, padded_folded_query: &str) -> Option<&'static str> {
    std::iter::once(pack.id)
        .chain(pack.aliases.iter().copied())
        .chain(std::iter::once(pack.title))
        .filter(|name| contains_phrase(padded_folded_query, name))
        .max_by_key(|name| fold(name).len())
}

/// Grammatical glue and task verbs that carry no class signal; excluded
/// from token-overlap scoring so every pack does not match every task.
const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "be", "check", "find", "fix", "for", "from", "hunt", "in", "into",
    "is", "it", "look", "of", "on", "or", "please", "test", "that", "the", "this", "to", "with",
];

/// Light plural folding so `tokens`/`token` and `cookies`/`cookie` overlap.
/// Applied identically to query and pack tokens, so consistency matters
/// more than linguistic correctness.
fn normalize_token(token: &str) -> String {
    if token.len() > 3 && token.ends_with('s') && !token.ends_with("ss") {
        token[..token.len() - 1].to_string()
    } else {
        token.to_string()
    }
}

/// Distinct, normalized, non-stopword query tokens in first-seen order.
fn query_tokens(folded_query: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut tokens = Vec::new();
    for raw in folded_query.split(' ') {
        if raw.len() < 2 || STOPWORDS.contains(&raw) {
            continue;
        }
        let token = normalize_token(raw);
        if seen.insert(token.clone()) {
            tokens.push(token);
        }
    }
    tokens
}

/// Normalized token set over a pack's descriptive fields (id, title,
/// aliases, signals, surfaces). Proof/severity prose is excluded: it is
/// guidance for after selection, not a selection signal.
fn pack_tokens(pack: &KnowledgePack) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let fields = std::iter::once(pack.id)
        .chain(std::iter::once(pack.title))
        .chain(pack.aliases.iter().copied())
        .chain(pack.signals.iter().copied())
        .chain(pack.surfaces.iter().copied());
    for field in fields {
        for raw in fold(field).split(' ') {
            if raw.len() >= 2 && !STOPWORDS.contains(&raw) {
                tokens.insert(normalize_token(raw));
            }
        }
    }
    tokens
}

/// Catalog entry constructor. The two wrappers pin the family invariants:
/// vulnerability packs live under `bugbounty` with reference `pack-<id>`
/// and a long-form `hunt-*` playbook; coding packs live under
/// `coding-playbooks` with the bare id as reference and no playbook.
macro_rules! pack {
    (
        $id:literal, $title:literal, $kind:expr, $parent:literal,
        $reference:expr, $playbook:expr,
        aliases: [$($alias:literal),+ $(,)?],
        signals: [$($signal:literal),+ $(,)?],
        surfaces: [$($surface:literal),+ $(,)?],
        proof: $proof:literal,
        false_positives: $false_positives:literal,
        severity: $severity:literal,
        chains: $chains:literal $(,)?
    ) => {
        KnowledgePack {
            id: $id,
            title: $title,
            kind: $kind,
            parent_skill: $parent,
            reference: $reference,
            playbook_reference: $playbook,
            aliases: &[$($alias),+],
            signals: &[$($signal),+],
            surfaces: &[$($surface),+],
            proof: $proof,
            false_positives: $false_positives,
            severity: $severity,
            chains: $chains,
        }
    };
}

macro_rules! vuln_pack {
    (
        $id:literal, $title:literal, $playbook:literal,
        aliases: [$($alias:literal),+ $(,)?],
        signals: [$($signal:literal),+ $(,)?],
        surfaces: [$($surface:literal),+ $(,)?],
        proof: $proof:literal,
        false_positives: $false_positives:literal,
        severity: $severity:literal,
        chains: $chains:literal $(,)?
    ) => {
        pack!(
            $id,
            $title,
            PackKind::Vulnerability,
            "bugbounty",
            concat!("pack-", $id),
            Some($playbook),
            aliases: [$($alias),+],
            signals: [$($signal),+],
            surfaces: [$($surface),+],
            proof: $proof,
            false_positives: $false_positives,
            severity: $severity,
            chains: $chains
        )
    };
}

macro_rules! incident_pack {
    (
        $id:literal, $title:literal,
        aliases: [$($alias:literal),+ $(,)?],
        signals: [$($signal:literal),+ $(,)?],
        surfaces: [$($surface:literal),+ $(,)?],
        proof: $proof:literal,
        false_positives: $false_positives:literal,
        severity: $severity:literal,
        chains: $chains:literal $(,)?
    ) => {
        pack!(
            $id,
            $title,
            PackKind::Vulnerability,
            "bugbounty",
            concat!("pack-", $id),
            None,
            aliases: [$($alias),+],
            signals: [$($signal),+],
            surfaces: [$($surface),+],
            proof: $proof,
            false_positives: $false_positives,
            severity: $severity,
            chains: $chains
        )
    };
}

macro_rules! coding_pack {
    (
        $id:literal, $title:literal,
        aliases: [$($alias:literal),+ $(,)?],
        signals: [$($signal:literal),+ $(,)?],
        surfaces: [$($surface:literal),+ $(,)?],
        proof: $proof:literal,
        false_positives: $false_positives:literal,
        severity: $severity:literal,
        chains: $chains:literal $(,)?
    ) => {
        pack!(
            $id,
            $title,
            PackKind::Coding,
            "coding-playbooks",
            $id,
            None,
            aliases: [$($alias),+],
            signals: [$($signal),+],
            surfaces: [$($surface),+],
            proof: $proof,
            false_positives: $false_positives,
            severity: $severity,
            chains: $chains
        )
    };
}

/// The 39 vulnerability-class packs (30 class packs plus 9 incident-derived
/// packs from the hackingincidents.ai dataset, MIT), parent skill `bugbounty`.
pub static VULNERABILITY_PACKS: &[KnowledgePack] = &[
    vuln_pack!(
        "idor",
        "Insecure Direct Object Reference",
        "hunt-idor",
        aliases: ["bola", "broken object level authorization", "insecure direct object reference", "object level authorization", "tenant isolation bypass"],
        signals: ["sequential ids", "object id in url", "user_id parameter", "invoice download", "cross tenant", "graphql node id"],
        surfaces: ["REST resource paths like /users/{id}/orders", "invoice, receipt, and document download endpoints", "GraphQL node and by-id query resolvers", "export and report jobs keyed by object id", "support or impersonation views of a customer record", "websocket room and channel ids"],
        proof: "Two attacker-controlled accounts A and B with a private marker on B's object; A's token fetching B's id returns B's private field or file. Carry the exact request/response, A's own-object control, and a nonexistent-id control showing the difference is authorization, not routing.",
        false_positives: "Kill first: objects that are public or shared by design, enumerable ids that still return 403/404, own-account-only access, and UUID unguessability offered as the only control without a cross-account read.",
        severity: "High to critical for cross-tenant writes, admin objects, or bulk-readable PII and financial records; medium for single-record private reads; low for public metadata behind an id.",
        chains: "Enumerable ids plus a list/export endpoint become bulk PII harvest; write IDOR on email or payout fields becomes account takeover; read IDOR on reset or invite objects feeds account-recovery.",
    ),
    vuln_pack!(
        "xss",
        "Cross-Site Scripting",
        "hunt-xss",
        aliases: ["cross site scripting", "stored xss", "reflected xss", "dom xss", "blind xss"],
        signals: ["reflected parameter", "rich text editor", "innerhtml sink", "svg preview", "stored comment", "markdown rendering"],
        surfaces: ["search and error pages reflecting query parameters", "comments, profiles, and support tickets rendered to others", "admin dashboards viewing user-supplied content", "SVG and HTML file previews", "DOM sinks: innerHTML, document.write, location.hash handlers", "webmail rendering of message bodies and headers"],
        proof: "A unique marker payload executing in a victim-context browser on the target origin (alert or document.domain capture), with the delivery request, the rendering page, and the CSP in force. State stored, reflected, or DOM and whose browser executes it.",
        false_positives: "Kill first: reflection that is output-encoded or lands in textContent, self-XSS only reachable in the attacker's own session, sandboxed iframes on an opaque origin, and scanner markers sitting safely inside an encoded attribute.",
        severity: "High for stored XSS executing for admins or many users; medium for reflected XSS needing a victim click; low to informational for self-XSS. HttpOnly cookies limit session theft, not action forgery from the page.",
        chains: "Stored admin XSS performs admin actions with the admin's session; XSS reads CSRF tokens and defeats csrf defenses; XSS on account pages changes email or payout details toward takeover.",
    ),
    vuln_pack!(
        "ssrf",
        "Server-Side Request Forgery",
        "hunt-ssrf",
        aliases: ["server side request forgery", "blind ssrf", "url fetch abuse", "webhook ssrf"],
        signals: ["webhook test", "link preview", "import from url", "url fetch parameter", "metadata endpoint", "avatar import"],
        surfaces: ["webhook delivery and test-fire endpoints", "import-from-URL features for feeds, images, and documents", "link unfurl and preview generators", "PDF and screenshot renderers fetching remote assets", "image proxies and avatar importers", "third-party integration callbacks the server dereferences"],
        proof: "A controlled collaborator URL with a unique token receiving a hit from the server's egress address and user-agent, or a response/timing differential proving reach to an internal address. Carry the exact request, the callback log line, and a blocked-internal control if a filter is claimed bypassed.",
        false_positives: "Kill first: fetches that happen in the browser, not the server; a plain open redirect; DNS resolution without a connection; a fixed allowlisted host the user cannot influence; and a user pointing their own webhook at their own server with no internal reach.",
        severity: "Critical to high when cloud metadata or internal admin services answer; medium for blind egress-only SSRF; low when fetching arbitrary public URLs is the documented feature and internal ranges are provably blocked.",
        chains: "SSRF to cloud metadata yields instance credentials; SSRF to internal admin APIs bypasses network trust; an open redirect on an allowlisted host becomes the filter bypass.",
    ),
    vuln_pack!(
        "sqli",
        "SQL Injection",
        "hunt-sqli",
        aliases: ["sql injection", "blind sqli", "union based injection", "second order sqli"],
        signals: ["sort parameter", "filter parameter", "quote error", "boolean differential", "report query", "order by injection"],
        surfaces: ["search, filter, and sort parameters on list endpoints", "login and account lookup forms", "reporting and export queries with user-chosen columns", "admin lookup and support search tools", "API filter DSLs translated into WHERE clauses", "stored profile fields later interpolated into another query"],
        proof: "A reproducible true/false payload pair with opposite responses, a timed payload with repeated samples against a no-delay control, or extracted proof such as the database version or one marker row. Carry both payloads and both responses; never destructive statements.",
        false_positives: "Kill first: a generic 500 or WAF block page on a quote with no boolean differential, ORM parameterization where only the error text changes, single-sample timing jitter, and client-side filtering mistaken for query behavior.",
        severity: "Critical for authentication bypass or bulk data extraction; high for blind extraction of sensitive tables; medium for injection confined to a low-value reporting query with no sensitive rows reachable.",
        chains: "Login injection becomes auth bypass; extraction of password hashes or reset tokens feeds account takeover; second-order injection fires later in an admin report with higher privilege.",
    ),
    vuln_pack!(
        "auth",
        "Authentication Bypass",
        "hunt-auth-bypass",
        aliases: ["authentication bypass", "auth bypass", "login bypass", "broken authentication"],
        signals: ["empty password accepted", "magic link reuse", "legacy api login", "remember me token", "sso fallback", "skip otp step"],
        surfaces: ["login, magic-link, and account-activation flows", "legacy and mobile API authentication beside the web login", "SSO fallback to password login", "remember-me cookies and long-lived device tokens", "separate admin login paths", "multi-step login where later steps are directly addressable"],
        proof: "An unauthenticated or wrong-credential session reaching an authenticated identity endpoint as a test victim, with whoami before and after and the exact step sequence. No victim password may be used anywhere in the chain.",
        false_positives: "Kill first: logging into your own account, intended demo or test accounts, account enumeration alone (report it separately at low severity), missing rate limiting with no demonstrated takeover, and a stale session from an earlier legitimate login not cleared between tests.",
        severity: "Critical for bypass into any account or an admin; high when a precondition like a known email or a leaked link is required; medium for enumeration or weak throttling that only assists guessing.",
        chains: "Enumeration plus a weak reset flow becomes takeover; a leaked magic link in logs or referrers becomes a session; bypass on a legacy API version undermines hardened web login and mfa.",
    ),
    vuln_pack!(
        "oauth",
        "OAuth and OpenID Connect Flaws",
        "hunt-oauth",
        aliases: ["oauth2", "oidc", "openid connect", "authorization code flow", "social login"],
        signals: ["redirect_uri parameter", "missing state", "code reuse", "pkce absent", "account linking", "id token audience"],
        surfaces: ["/authorize and callback endpoints", "mobile deep-link and custom-scheme redirects", "account-linking settings for social identities", "token endpoint grant handling", "discovery document and JWKS handling", "implicit and hybrid response types"],
        proof: "An attacker authorization code or token bound to a victim session, a victim code delivered to an attacker-controlled redirect, or a social identity linked to a victim account — with whoami before and after and the state/PKCE artifacts shown present or absent.",
        false_positives: "Kill first: redirects confined to registered hosts with no takeover path, linking your own social account to your own account, public client_id exposure, and scope names in a consent screen with no excess access granted.",
        severity: "Critical for account takeover via code, token, or linking flaws; high for token leakage to a third party; medium for an open redirect inside the flow that cannot yet capture a code.",
        chains: "Open redirect on a registered host leaks codes; subdomain takeover captures a registered redirect_uri; unverified-email account linking merges an attacker identity into a victim account.",
    ),
    vuln_pack!(
        "jwt",
        "JSON Web Token Flaws",
        "hunt-jwt",
        aliases: ["json web token", "jwt alg none", "kid injection", "jku x5u", "token forgery"],
        signals: ["bearer jwt", "alg header", "kid parameter", "weak hs256 secret", "role claim", "jwks url"],
        surfaces: ["API bearer-token authentication", "websocket handshake tokens", "password-reset and invite JWTs", "service-to-service tokens", "mobile session JWTs", "admin role claims checked from the token"],
        proof: "A forged or modified token — changed sub, role, or expiry — accepted by a protected endpoint, shown beside the original token and the endpoint response. Name the verification flaw: alg confusion, none, kid traversal, embedded jwk, or cracked weak secret.",
        false_positives: "Kill first: decode-only display of claims, tampered tokens correctly rejected, expired tokens accepted only on public endpoints, a client-side secret the server does not actually verify against, and alg=none cleanly refused.",
        severity: "Critical for sub or role forgery; high for expiry or audience checks missing on sensitive APIs; medium for sensitive claims readable by anyone holding the token.",
        chains: "Role-claim forgery reaches admin functions; kid path traversal points verification at a known file; a cracked HS256 secret forges any user including support staff.",
    ),
    vuln_pack!(
        "graphql",
        "GraphQL API Flaws",
        "hunt-graphql",
        aliases: ["graphql api", "introspection abuse", "batching attack", "alias overloading", "field level authorization"],
        signals: ["graphql endpoint", "introspection enabled", "nested query depth", "alias batching", "mutation csrf", "persisted queries"],
        surfaces: ["queries, mutations, and subscriptions on one endpoint", "node and interface resolvers resolving global ids", "batched operation arrays", "file-upload mutations", "admin-only fields present in the public schema", "persisted-query allowlists and their fallbacks"],
        proof: "An operation run as a low-privilege user returning a forbidden field or object, or performing a forbidden mutation, with the exact operation document and response. Introspection output is supporting evidence, never the finding itself.",
        false_positives: "Kill first: introspection enabled with all fields properly authorized, public fields mistaken for private ones, complexity-limit errors, batching where each item is authenticated and rate-limited, and schema names without data behind them.",
        severity: "Set by the field or mutation reached: critical for admin mutations or bulk PII, high for single-record authorization gaps, medium for batching that defeats OTP or login throttling, low for introspection alone.",
        chains: "Node-id resolution without object checks is idor at schema scale; alias batching multiplies OTP guesses past rate limits; cookie-authenticated mutations without tokens are csrf with a GraphQL accent.",
    ),
    vuln_pack!(
        "race",
        "Race Conditions",
        "hunt-race",
        aliases: ["race condition", "toctou", "limit overrun", "double spend", "concurrent request abuse"],
        signals: ["coupon redemption", "balance transfer", "single use token", "inventory checkout", "otp attempt counter", "seat limit"],
        surfaces: ["payments, wallet debits, and gift-card redemption", "checkout stock reservation", "trial, seat, and quota enforcement", "password-reset and invite token consumption", "coupon and referral-credit redemption", "rate-limit and attempt counters"],
        proof: "N synchronized parallel requests whose final state breaks the invariant — balance, redemption count, or quota — beside a sequential control that correctly fails on the second attempt. Carry the ledger or count before and after, not just response codes.",
        false_positives: "Kill first: eventual-consistency display lag with a correct final ledger, idempotency keys correctly deduplicating retries, UI double-clicks with no state gain, and a timing window that will not reproduce across repeated runs.",
        severity: "High when money, credit, or quota is created from nothing; medium for coupon or trial overrun; low for counters like likes or votes with no economic value.",
        chains: "Coupon race plus stacking compounds discount abuse; balance race creates withdrawable funds; racing the OTP attempt counter reopens mfa brute force.",
    ),
    vuln_pack!(
        "business-logic",
        "Business Logic Flaws",
        "hunt-business-logic",
        aliases: ["business logic flaw", "workflow bypass", "price manipulation", "negative quantity", "coupon stacking"],
        signals: ["client supplied price", "negative amount", "skip checkout step", "currency rounding", "trial restart", "refund method change"],
        surfaces: ["cart, checkout, and payment amount handling", "refunds, credits, and payout destinations", "subscriptions, trials, and plan changes", "approval and verification workflows with ordered steps", "loyalty points earning and redemption", "booking and fare-rule enforcement"],
        proof: "A completed order or workflow state at the manipulated price, quantity, or skipped step, with the order or ledger artifact and the honest control price beside it. A changed number in the UI that the server corrects is not proof.",
        false_positives: "Kill first: display totals the server overrides at charge time, promotions intended to stack, cent-level rounding inside stated policy, test-mode payments, and public discount codes used as published.",
        severity: "High for free goods, cash-out refunds, or skipped identity verification; medium for trial and quota abuse at scale; low for cosmetic workflow oddities with no value transfer.",
        chains: "Logic flaws multiply under race conditions; refund-to-different-method turns store credit into cash; skipping a verification step feeds auth and account-recovery abuse.",
    ),
    vuln_pack!(
        "upload",
        "Unrestricted File Upload",
        "hunt-upload",
        aliases: ["file upload", "unrestricted upload", "rce upload", "zip slip upload"],
        signals: ["avatar upload", "extension blacklist", "content type trust", "zip import", "svg upload", "filename traversal"],
        surfaces: ["profile, media, and document uploads", "ZIP, CSV, and bulk-data importers", "support-ticket attachments rendered to agents", "plugin and theme upload in admin panels", "resumable and chunked upload assembly", "image-processing pipelines parsing attacker files"],
        proof: "The uploaded file stored and then executed, rendered, or parsed in a dangerous context — a unique marker returned from its URL or detonated in a viewer's browser — with the blocked-extension control beside the accepted bypass. Mere acceptance of a file is not proof.",
        false_positives: "Kill first: files stored privately under random names and served as attachments, dangerous extensions accepted but never executed or rendered inline, quarantined uploads, and admin-only code upload that is the documented feature.",
        severity: "Critical for code execution in the app context; high for stored XSS via SVG/HTML or overwrite of existing files; medium for private-file placement without a read or render path.",
        chains: "SVG upload becomes stored xss for viewers; ZIP entry traversal overwrites config or templates; upload plus path-traversal places a file where the server will run it.",
    ),
    vuln_pack!(
        "ssti",
        "Server-Side Template Injection",
        "hunt-ssti",
        aliases: ["server side template injection", "template injection", "jinja injection", "twig injection", "freemarker injection"],
        signals: ["email template preview", "template expression reflected", "custom template editor", "pdf template variables", "notification template", "error page template"],
        surfaces: ["email and notification template rendering", "invoice and PDF generation from templates", "CMS theme and landing-page builders", "marketing personalization fields", "error pages interpolating user input into a template", "report templates with user-chosen expressions"],
        proof: "An arithmetic marker with unique operands evaluating server-side in the rendered output, beside a literal control that does not evaluate. If sandbox escape or config access is claimed, carry that output too, redacted.",
        false_positives: "Kill first: client-side template expressions evaluated in the browser, markdown rendering mistaken for templating, arithmetic performed by an intended calculator or formula feature, and braces that come back escaped.",
        severity: "Critical when the sandbox escape reaches code execution or secrets; high for server-side data or config reads; medium for blind evaluation with only timing or error oracles.",
        chains: "Template injection escapes to config and environment secrets; email-template injection sends attacker content from a trusted sender; PDF template flaws pair with ssrf through remote asset includes.",
    ),
    vuln_pack!(
        "xxe",
        "XML External Entity Injection",
        "hunt-xxe",
        aliases: ["xml external entity", "xxe injection", "xml parser abuse", "svg xxe", "docx xxe"],
        signals: ["xml import", "svg parsed server side", "docx import", "soap service", "feed import", "doctype accepted"],
        surfaces: ["XML and SOAP API endpoints", "Office document (DOCX/XLSX) importers", "SVG processing pipelines", "RSS and feed readers", "XML config and data import", "SAML assertion parsing at the ACS"],
        proof: "An external entity resolving to a controlled collaborator with a unique token from the server, or a local-file marker appearing in the response or error, with the DTD payload shown. State which parser and feature resolved it.",
        false_positives: "Kill first: entities declared but never resolved, DOCTYPE stripped by schema validation before parsing, callbacks originating from a browser preview rather than the server, and entity-expansion denial of service offered as the whole finding.",
        severity: "High for local-file disclosure or internal-network reach; medium for blind callback-only confirmation; low for a DOCTYPE accepted with resolution provably disabled.",
        chains: "XXE is ssrf wearing XML: metadata endpoints and internal services answer the parser; SVG XXE fires during upload processing; SAML assertion XXE attacks the SSO trust path.",
    ),
    vuln_pack!(
        "deserialization",
        "Insecure Deserialization",
        "hunt-deserialization",
        aliases: ["insecure deserialization", "object injection", "pickle deserialization", "java deserialization", "php object injection"],
        signals: ["serialized cookie", "viewstate", "pickle blob", "serialized state parameter", "unsafe yaml load", "remember me serialized"],
        surfaces: ["session and remember-me cookies carrying serialized objects", "cache and queue messages deserialized by workers", "import/export of serialized application state", "RPC payloads in native serialization formats", "file uploads containing serialized state", "signed blobs whose signature is not verified"],
        proof: "A crafted object triggering a named gadget effect in the application context — a collaborator callback, a marker file or property change, an auth-state flip — beside a benign-object control. Name the class chain; a stack trace alone is a lead, not proof.",
        false_positives: "Kill first: signed or encrypted blobs where tampering is rejected, JSON mistaken for native serialization, a missing gadget chain where every attempt only throws, and loading your own local file by design.",
        severity: "Critical for gadget chains reaching code execution; high for property injection that flips roles or auth state; medium for reliable parser crashes without a chain.",
        chains: "Cookie object injection rewrites the session's role; queue-message deserialization executes in a worker with broader privileges; YAML unsafe load turns a config import into code execution.",
    ),
    vuln_pack!(
        "cache",
        "Web Cache Poisoning and Deception",
        "hunt-cache-poisoning",
        aliases: ["cache poisoning", "web cache deception", "cache key flaw", "unkeyed header", "cdn cache abuse"],
        signals: ["x-forwarded-host reflected", "cache hit header", "static extension dynamic page", "unkeyed query parameter", "vary header missing", "cdn in front"],
        surfaces: ["CDN edge caches and reverse proxies", "static-asset paths that also serve dynamic pages", "localized and device-variant pages", "API response caches keyed on path only", "account pages reachable with a .css or .js suffix", "password-reset and login pages behind the cache"],
        proof: "A poisoned response served to a second clean client with the attacker's marker, cache-status and age headers attached, or a private page fetched unauthenticated from cache after a victim visit. Poisoning only your own browser cache proves nothing.",
        false_positives: "Kill first: markers reflected but never stored, responses honoring private/no-store, cache-busters required to see the poison, query parameters that are in fact part of the cache key, and per-user cache partitions.",
        severity: "High for stored XSS or redirect poisoning served to many visitors, or private account data cached publicly; medium for targeted deception of one victim class; low for cosmetic content poisoning.",
        chains: "Cache poisoning stores xss or an open-redirect for every visitor; cache deception leaks session-bearing pages; host-header poisoning of reset emails feeds account-recovery.",
    ),
    vuln_pack!(
        "cors",
        "CORS Misconfiguration",
        "hunt-cors",
        aliases: ["cross origin resource sharing", "cors misconfiguration", "origin reflection", "null origin", "credentialed cors"],
        signals: ["allow origin reflects", "allow credentials true", "null origin accepted", "origin regex bypass", "preflight cache", "acao header"],
        surfaces: ["authenticated JSON API endpoints", "account and profile data endpoints", "admin APIs reachable with cookies", "token and session endpoints", "internal APIs exposed to browser origins", "file-download endpoints with credentialed reads"],
        proof: "A cross-origin page reading an authenticated response body with the victim's cookies attached — the fetch with credentials included, the ACAO/ACAC headers, and a private marker from the body. Headers alone are a hypothesis.",
        false_positives: "Kill first: wildcard origin without credentials on public data, reflected origin with credentials disallowed and nothing private readable, preflight success with the actual response blocked, and APIs authenticated by bearer token rather than ambient cookies.",
        severity: "High when sensitive account data is readable cross-origin with credentials; medium for limited or low-sensitivity fields; low to informational for public data or header-only observations.",
        chains: "Credentialed CORS reads CSRF tokens and profile PII, then csrf defenses fall; CORS plus an admin API exposes data the UI never shows; null-origin acceptance weaponizes sandboxed iframes and file URLs.",
    ),
    vuln_pack!(
        "subdomain-takeover",
        "Subdomain Takeover",
        "hunt-subdomain-takeover",
        aliases: ["dangling dns", "cname takeover", "orphaned subdomain"],
        signals: ["cname to deleted service", "provider not found page", "stale dns record", "orphaned bucket", "certificate transparency orphan", "nxdomain fingerprint"],
        surfaces: ["marketing, help, and status subdomains on SaaS tenants", "object-storage buckets behind CNAMEs", "GitHub Pages and similar static hosts", "deleted Heroku, Azure, or app-platform instances", "Shopify, Zendesk, and support-desk tenants", "email-sending and tracking subdomains"],
        proof: "The dangling resource claimed at the provider and serving a unique marker on the target subdomain over HTTP or HTTPS, with the DNS chain shown. A provider fingerprint page alone is a lead; control of the name is the proof. Release or hold per program rules after capture.",
        false_positives: "Kill first: providers that block reclaiming deleted names, wildcard DNS answering for everything, internal-only records, fingerprint pages where the tenant still exists, and names whose takeover would require the victim's own provider account.",
        severity: "High when the subdomain shares cookie scope with the app, is a registered OAuth redirect host, or sends trusted email; medium for standalone content control; low for parked names with no trust attached.",
        chains: "Takeover of a registered redirect host captures oauth codes; cookie tossing from a taken subdomain fixates sessions; a trusted taken name hosts convincing reset and login pages.",
    ),
    vuln_pack!(
        "csrf",
        "Cross-Site Request Forgery",
        "hunt-csrf",
        aliases: ["cross site request forgery", "csrf token bypass", "same site bypass", "login csrf"],
        signals: ["state change via get", "csrf token missing", "samesite none cookie", "text plain json post", "method override", "token not validated"],
        surfaces: ["email, password, and payout-detail changes", "transfers and payment actions", "admin state-changing actions", "cookie-authenticated API mutations", "OAuth account linking", "login and logout endpoints"],
        proof: "A cross-origin form or fetch from an attacker origin performing the action in a victim-context browser, with account state before and after and the token shown absent, invalid-but-accepted, or not bound to the session. Note the SameSite posture that permitted it.",
        false_positives: "Kill first: bearer-token APIs with no ambient cookie, tokens actually validated, custom headers that force a failing preflight, SameSite=Lax blocking the cross-site POST with only safe GETs exposed, and actions demonstrated only in the attacker's own account.",
        severity: "High for account takeover paths (email change, payout change) and money movement; medium for settings and content actions; low for logout CSRF alone.",
        chains: "CSRF email change is full account takeover once reset mail follows; login CSRF makes the victim operate inside the attacker's account; any xss or cors flaw that reads tokens removes the CSRF defense entirely.",
    ),
    vuln_pack!(
        "prototype-pollution",
        "Prototype Pollution",
        "hunt-prototype-pollution",
        aliases: ["pp gadget", "__proto__ pollution", "constructor prototype", "js object merge"],
        signals: ["deep merge json", "bracket notation query", "lodash merge", "config object assignment", "json patch path", "defaults merge"],
        surfaces: ["Node API bodies deep-merged into objects", "settings and profile update endpoints", "query-string parsers with bracket notation", "template-engine option objects", "cache and session objects keyed by user input", "client-side state merged from URL parameters"],
        proof: "A polluted property appearing on a fresh object or in a later response, or a named gadget changing behavior — an auth flag, a template option, a polluted default — with the payload path shown and server-side versus client-side stated. Note cleanup or restart needs.",
        false_positives: "Kill first: __proto__ stored as an ordinary own key with Object.prototype untouched, frozen prototypes, JSON parsing alone without a merge, client-side self-pollution in the attacker's own page, and key sanitizers that strip the path.",
        severity: "High for server-side gadgets reaching auth bypass or code execution; medium for configuration or denial-of-service effects; low for client-side pollution needing a separate gadget to matter.",
        chains: "Pollution reaches template-engine gadgets for code execution; a polluted isAdmin default flips authorization checks; polluted cache options poison responses for other users.",
    ),
    vuln_pack!(
        "path-traversal",
        "Path Traversal and Local File Inclusion",
        "hunt-path-traversal",
        aliases: ["directory traversal", "lfi", "local file inclusion", "dot dot slash", "arbitrary file read"],
        signals: ["file name parameter", "download endpoint", "template path parameter", "language file include", "zip entry names", "static file handler"],
        surfaces: ["download and export endpoints taking a filename", "image and file serving by path", "template and locale file loading", "log and backup viewers", "restore-from-backup flows", "plugin and theme file editors"],
        proof: "A known file outside the intended directory read back with recognizable marker lines, redacted, beside an inside-directory control and the exact traversal encoding that worked. Write or overwrite variants are separate, stronger claims needing their own artifact.",
        false_positives: "Kill first: generic 403/404 for every attempt, filenames reduced to their basename, files that are public by design, error messages disclosing a path without file contents, and null-byte tricks on modern runtimes that reject them.",
        severity: "High for configuration, credential, or key material reads; medium for source-code disclosure; low for traversing between public files. Write traversal escalates toward code execution.",
        chains: "Config reads hand over database and API secrets; traversal plus upload overwrites templates or code; included log files turn stored input into executed code in classic LFI setups.",
    ),
    vuln_pack!(
        "command-injection",
        "OS Command Injection",
        "hunt-command-injection",
        aliases: ["os command injection", "shell injection", "command execution", "argument injection", "rce via shell"],
        signals: ["ping utility", "ffmpeg arguments", "git clone url", "host parameter shell", "export script", "image resize options"],
        surfaces: ["network diagnostic tools (ping, nslookup, traceroute)", "media conversion with user-chosen filenames or options", "backup and export jobs shelling out", "admin maintenance utilities", "webhook and integration script runners", "filenames interpolated into shell commands"],
        proof: "A unique marker in command output, a controlled callback, or a repeatable time delay from an injected separator or argument, beside a benign control input. Benign marker commands only; no destructive or data-bearing payloads.",
        false_positives: "Kill first: exec-array invocation with no shell where metacharacters are inert, arguments escaped or allowlisted, error text with no execution oracle, an intended admin terminal, and DNS callbacks explained by ordinary resolution of the supplied hostname.",
        severity: "Critical for command execution as the application user; high for blind execution with a reliable oracle; medium for argument injection confined to one tool's options.",
        chains: "Command execution reads config and environment secrets directly; argument injection into archive or conversion tools writes files; a shell in a worker reaches internal services the web tier cannot.",
    ),
    vuln_pack!(
        "nosql",
        "NoSQL Injection",
        "hunt-nosql",
        aliases: ["nosql injection", "mongodb injection", "operator injection", "$where injection", "json query injection"],
        signals: ["json login body", "dollar gt operator", "mongo filter parameter", "regex search parameter", "array parameter type juggling", "aggregation pipeline input"],
        surfaces: ["login queries built from JSON bodies", "search and filter APIs over document stores", "password-reset and account lookup by email", "admin query and reporting tools", "aggregation pipelines accepting user stages", "session and token lookup queries"],
        proof: "An operator payload authenticating as a test user or returning records a literal string cannot, with the literal-string control failing beside it and the exact JSON shown. Boolean or regex extraction claims need the differential responses.",
        false_positives: "Kill first: operators stored or compared as literal strings, schema validation casting input to string before the query, public search where regex matching is the feature, and parser errors with no query effect.",
        severity: "Critical for authentication bypass; high for extraction of tokens or PII through boolean/regex oracles; medium for filter bypass exposing non-sensitive records.",
        chains: "Operator login bypass is auth bypass with a JSON accent; regex extraction recovers reset tokens character by character; pipeline-stage injection reaches collections the API never exposes.",
    ),
    vuln_pack!(
        "websocket",
        "WebSocket Flaws",
        "hunt-websocket",
        aliases: ["websocket hijack", "cswsh", "cross site websocket hijacking", "ws auth bypass", "socket.io abuse"],
        signals: ["cookie only handshake", "no origin check", "room join by id", "token in url query", "socket.io polling", "message action unauthenticated"],
        surfaces: ["chat and support sockets", "live notifications and trading feeds", "collaborative document channels", "admin event streams", "game and lobby rooms", "device-control and presence sockets"],
        proof: "A cross-origin page opening the socket with victim cookies and reading or sending a marker message, or a low-privilege user joining a private room and receiving its events — handshake request and frames captured. State which check was missing: origin, auth, or per-message authorization.",
        false_positives: "Kill first: bearer tokens required in the handshake rather than ambient cookies, enforced origin allowlists, public broadcast channels, and sockets that only echo the sender's own messages.",
        severity: "High for private data streams or state-changing messages; medium for send-only hijacking; low for public feeds. Tokens in URLs raise severity when logs or referrers leak them.",
        chains: "Room-id guessing is idor over sockets; hijacked sockets perform account actions like csrf without token friction; leaked handshake tokens replay as session credentials.",
    ),
    vuln_pack!(
        "saml",
        "SAML Single Sign-On Flaws",
        "hunt-saml-sso",
        aliases: ["saml sso", "saml signature wrapping", "xml signature bypass", "sso assertion", "nameid spoofing"],
        signals: ["saml acs endpoint", "assertion signature optional", "nameid is email", "idp initiated flow", "audience not checked", "jit provisioning"],
        surfaces: ["assertion consumer service (ACS) callback", "SP and IdP metadata endpoints", "SSO account linking and email matching", "per-tenant SSO configuration", "just-in-time user provisioning from attributes", "single logout handling"],
        proof: "A modified assertion — NameID or attributes changed, signature wrapped, removed, or replayed — accepted to create a session as a test victim, with whoami after login and a redacted diff of original versus tampered assertion.",
        false_positives: "Kill first: signatures validated over the whole assertion with tampering rejected, attacks confined to an IdP the tester controls with no victim tenant trusting it, public metadata, and email changes inside your own IdP that map only to your own account.",
        severity: "Critical for SSO takeover or admin provisioning through attribute injection; high for cross-tenant assertion confusion; medium for logout and replay weaknesses with narrow windows.",
        chains: "Attribute injection into JIT provisioning mints admin accounts; XXE inside the assertion attacks the parser before signature checks; email NameID plus unverified linking merges attacker and victim identities.",
    ),
    vuln_pack!(
        "mfa",
        "Multi-Factor Authentication Bypass",
        "hunt-mfa",
        aliases: ["mfa bypass", "two factor bypass", "otp bypass", "totp bypass", "2fa fatigue"],
        signals: ["otp no rate limit", "backup codes predictable", "trusted device token", "mfa step skippable", "recovery downgrades mfa", "push approval spam"],
        surfaces: ["login OTP and push-approval steps", "backup and recovery codes", "trusted-device cookies", "account recovery that resets the second factor", "step-up authentication for sensitive actions", "API token creation gated by password only"],
        proof: "A password-only session reaching a protected page or action, an OTP accepted after reuse or expiry, or a code brute-forced within the attempt budget — with attempt counts and the auth level before and after. Use test accounts; never spam a real user's push approvals.",
        false_positives: "Kill first: effective rate limiting and lockout demonstrated by test, your own backup code used as designed, step-up enforced at the sensitive action even if browsing is allowed, and one-step TOTP clock drift within spec.",
        severity: "Critical for full bypass on admin or all accounts; high for code reuse or recovery downgrade; medium for push-fatigue susceptibility without an approval obtained.",
        chains: "MFA bypass cashes in any leaked password; recovery flows that reset MFA become the weakest factor; racing the attempt counter reopens OTP brute force.",
    ),
    vuln_pack!(
        "api",
        "API Authorization and Data Exposure",
        "hunt-api",
        aliases: ["api security", "rest api abuse", "mass assignment", "excessive data exposure", "broken function level authorization"],
        signals: ["swagger exposed", "admin api route", "role field accepted", "verbose user object", "old api version", "no rate limit sensitive"],
        surfaces: ["REST endpoints behind the web and mobile clients", "admin and internal API routes", "older API versions still routed", "bulk and export endpoints", "webhook and API-key management", "API keys and their scopes"],
        proof: "A low-privilege user invoking an admin function, setting a privileged field that persists (role, balance, verified flag), or receiving sensitive fields the UI never shows — exact request and response, with the field's effect verified on a follow-up read.",
        false_positives: "Kill first: privileged fields accepted in the request but ignored server-side, public API data documented as public, a Swagger document with every operation authorized, gateway rate limits the tester did not trigger, and admin routes returning 403.",
        severity: "Critical for mass assignment to admin or admin-function access; high for bulk sensitive-data exposure; medium for version drift where v1 skips checks v2 enforces.",
        chains: "Mass assignment mints admins; over-scoped API keys export whole datasets; excessive data exposure plus idor turns single-record reads into a harvest.",
    ),
    vuln_pack!(
        "open-redirect",
        "Open Redirect",
        "hunt-open-redirect",
        aliases: ["unvalidated redirect", "redirect parameter", "returnurl abuse", "oauth redirect"],
        signals: ["next parameter", "returnurl parameter", "redirect after login", "protocol relative url", "backslash redirect", "external url in email link"],
        surfaces: ["login and logout return-to parameters", "email click-tracking and unsubscribe links", "OAuth and SSO callback redirects", "payment-provider return URLs", "language and region switchers", "share and invite links carrying a destination"],
        proof: "A link on the target domain landing the browser on a controlled external site, with the encoding or parser trick shown beside the blocked plain form, and the trust context (login flow, official email) that makes the link credible.",
        false_positives: "Kill first: redirects confined to relative paths or an allowlist, warning interstitials naming the external destination, destinations the user typed into an address-bar feature themselves, and trusted subdomains with no attacker content.",
        severity: "Usually low to medium standalone as phishing leverage; high only when chained into OAuth code capture, SSO relay, or a payment flow. Report the chain, not just the bounce.",
        chains: "Redirects on registered OAuth hosts leak authorization codes; SSO relay through a trusted domain harvests credentials; cached redirects poison every visitor of a popular page.",
    ),
    vuln_pack!(
        "session",
        "Session Management Flaws",
        "hunt-session",
        aliases: ["session fixation", "session not invalidated", "cookie scope flaw", "predictable session token", "concurrent session abuse"],
        signals: ["session id unchanged after login", "logout token still works", "password change sessions alive", "cookie domain parent", "session id in url", "remember me rotation absent"],
        surfaces: ["login, logout, and privilege-change transitions", "password change and reset flows", "remember-me and refresh-token rotation", "subdomain applications sharing cookie scope", "mobile refresh tokens", "admin session handling"],
        proof: "A fixated session id becoming authenticated after victim login, or an old token still answering whoami after logout or password change — token fingerprints and timestamps shown, values redacted. Flag-only observations are supporting detail.",
        false_positives: "Kill first: ids rotating on login and privilege change, server-side invalidation actually enforced, cookie-flag absences with no demonstrated exploit, and reuse of your own session before any logout event.",
        severity: "High for fixation or post-reset session survival enabling takeover; medium for logout invalidation gaps; low for cookie-flag hardening notes without a working path.",
        chains: "Fixation plus subdomain cookie tossing plants a known session; surviving sessions make leaked tokens permanent; session ids in URLs leak through logs and referrers into account-recovery territory.",
    ),
    vuln_pack!(
        "account-recovery",
        "Account Recovery and Password Reset Flaws",
        "hunt-account-recovery",
        aliases: ["password reset flaw", "account recovery bypass", "reset token leakage", "forgot password abuse", "email change verification"],
        signals: ["reset token no expiry", "reset token reuse", "host header reset email", "token in referer", "security questions", "recovery email change"],
        surfaces: ["forgot-password and reset-link flows", "OTP-based reset and recovery codes", "email and phone change verification", "support-assisted recovery", "magic-link sign-in", "backup-email and recovery-contact settings"],
        proof: "A test victim's password reset without inbox access, a token accepted after use or expiry, or a reset email generated with an attacker host captured in the tester's own inbox — with whoami after the reset. Host-header proof must show the poisoned link, not just a reflected header.",
        false_positives: "Kill first: tokens delivered to and used from your own inbox as designed, single-use short-expiry tokens enforced, canonical domains ignoring the Host header, and account enumeration offered as the whole finding.",
        severity: "Critical for takeover of arbitrary accounts; high for token leakage through logs, referrers, or host-header poisoning; medium for enumeration and weak throttling that assists guessing.",
        chains: "Host-header reset poisoning delivers victim tokens to the attacker; recovery that resets MFA downgrades two factors to one; email-change without re-authentication plus csrf is silent takeover.",
    ),
    vuln_pack!(
        "headers",
        "Security Headers and Clickjacking",
        "hunt-headers",
        aliases: ["security headers", "clickjacking", "missing csp", "hsts missing", "content type sniffing", "referrer policy leak"],
        signals: ["no frame options", "frameable account page", "no nosniff", "referrer leaks token", "private page cacheable", "csp frame ancestors absent"],
        surfaces: ["account, settings, and payment pages", "login and SSO pages", "file-download serving with user content", "password-reset landing pages", "admin consoles", "embed widgets that are meant to be framed"],
        proof: "A framed sensitive page with a demonstrated click action, a reset or session token arriving in the Referer at a controlled site, or sniffed user content rendering as HTML — exact response headers attached. A scanner's missing-header list alone is not proof.",
        false_positives: "Kill first: CSP frame-ancestors present even without X-Frame-Options, public pages with no action to clickjack, SameSite cookies that leave the framed page unauthenticated, missing headers on JSON APIs, and scanner-only reports.",
        severity: "Low to medium by default; high only with a demonstrated click action on a sensitive flow or a token leak. Never rate a bare missing header above medium.",
        chains: "Clickjacking drives account changes like csrf with visual deception; referrer leakage hands reset tokens to third parties; missing nosniff plus upload serving becomes stored xss.",
    ),
    incident_pack!(
        "ai-agent-hijack",
        "AI Agent Hijack and Prompt Injection",
        aliases: ["prompt injection", "indirect prompt injection", "agent hijack", "agent takeover", "memory poisoning"],
        signals: ["agent reads untrusted content", "tool calling agent", "rag document ingestion", "agent memory store", "approval gate prompt"],
        surfaces: ["support and triage agents with tools", "RAG pipelines over user documents", "browser and email agents", "agent memory and note stores", "multi-agent delegation channels"],
        proof: "An inert canary instruction planted in authorized test content causes the agent to emit the canary marker or attempt a read-only/no-op tool call outside its task boundary, with a clean-content control showing normal behaviour. Stop at boundary proof; never steer a real agent to act on third parties.",
        false_positives: "Kill first: the agent quoting or summarizing the canary as data, refusal or safe-completion behaviour, and canary hits explained by the operator's own prompt rather than ingested content.",
        severity: "Critical when hijack reaches state-changing tools or cross-principal data; high for tool-boundary escape read-only; medium for output-only manipulation with no tool or data reach.",
        chains: "Hijack plus over-privileged tools becomes credential-harvesting-surfaces; poisoned memory makes one injection persistent; MCP tool descriptions are an injection channel into mcp-supply-chain.",
    ),
    incident_pack!(
        "mcp-supply-chain",
        "MCP Server and Tool Supply Chain",
        aliases: ["mcp poisoning", "tool poisoning", "rug pull tool description", "malicious mcp server", "tool shadowing"],
        signals: ["mcp.json project config", "tool description changed", "unpinned mcp server package", "lookalike server name", "broad tool permissions"],
        surfaces: ["project and user MCP configuration", "tool description and schema text", "server package provenance and pinning", "tool permission annotations", "auto-loaded workspace servers"],
        proof: "A fixture server whose description carries an inert canary instruction changes agent behaviour in a sandbox, or a description-diff shows unreviewed instruction-bearing text shipped after approval — with pinned known-good control. Never publish or register impostor servers.",
        false_positives: "Kill first: description changes that are documentation-only with no instruction content, servers pinned by digest with verified provenance, and canary effects from the test harness prompt itself.",
        severity: "Critical for auto-loaded servers with shell/file tools; high for description rug-pulls after approval; medium for unpinned but reputable servers without instruction-bearing text.",
        chains: "Poisoned descriptions are ai-agent-hijack by supply chain; server packages ride npm/PyPI compromise; broad tool scopes turn hijack into credential access.",
    ),
    incident_pack!(
        "llm-endpoint-exposure",
        "LLM Endpoint Exposure and Llmjacking",
        aliases: ["llmjacking", "unauthenticated llm endpoint", "quota theft", "exposed model api", "embedded api key"],
        signals: ["model api no auth", "api key in client bundle", "no rate limit completion", "model escalation allowed", "usage billing anomaly"],
        surfaces: ["public inference endpoints and proxies", "client-embedded provider keys", "chat widgets backed by paid models", "batch and embedding APIs", "model selection parameters"],
        proof: "A no-key or bogus-key control fails while the exposed path returns one minimal canary completion, or an embedded key proves portable with a single bounded use — then stop and treat the key as compromised. Never consume quota for value or use leaked third-party keys.",
        false_positives: "Kill first: intentionally public free tiers with hard caps, demo endpoints on isolated zero-cost models, and keys scoped to a single public model with spend ceilings enforced server-side.",
        severity: "High for portable paid keys or uncapped paid-model access; medium for capped quota abuse; low for isolated free-tier exposure with enforced limits.",
        chains: "Stolen quota funds ops-automation at scale; embedded keys pair with credential-harvesting-surfaces; exposed agents escalate to exposed-ai-services.",
    ),
    incident_pack!(
        "ci-cd-agent-exploitation",
        "CI/CD and GitHub Actions Exploitation",
        aliases: ["github actions injection", "workflow injection", "pull request target abuse", "ci secret exfiltration", "unpinned action"],
        signals: ["pull_request_target checkout", "script injection issue title", "unpinned third party action", "self hosted runner", "oidc trust broad"],
        surfaces: ["workflow triggers and checkout refs", "expression interpolation in run steps", "action and image pinning", "secret and OIDC scoping", "cache and artifact boundaries", "self-hosted runner isolation"],
        proof: "In an authorized repository, a canary secret's boolean reachability (hash/length check, never exfiltration) from an untrusted-trigger workflow, or injection executing a harmless marker command — with a trusted-trigger control. Never copy real secrets to any runner.",
        false_positives: "Kill first: pull_request_target without untrusted checkout, expressions passed via env with quoting, actions pinned by digest, and secrets absent from the untrusted job by design.",
        severity: "Critical for org-secret reachability from fork triggers; high for repo-secret or OIDC cloud-role reach; medium for unpinned actions without secret access.",
        chains: "CI compromise is the supply-chain master key: package publishing, credential harvesting, and model artifact tampering all follow.",
    ),
    incident_pack!(
        "model-supply-chain",
        "Model and Dataset Supply Chain",
        aliases: ["malicious model", "model poisoning", "dataset poisoning", "pickle model load", "typosquat model"],
        signals: ["pickle weights download", "unpinned model revision", "lookalike publisher", "fine tune dataset provenance unknown", "trust remote code"],
        surfaces: ["model hub artifacts and revisions", "serialization formats and loaders", "fine-tuning datasets and eval sets", "publisher identity and signatures", "inference loading sandboxes"],
        proof: "Static evidence a code-bearing artifact loads in the target path (format plus loader call site), or a sandbox load of a fixture artifact executing a harmless marker, with known-good control. Never craft or publish poisoned artifacts; never load suspect models outside a sandbox.",
        false_positives: "Kill first: safetensors-only loading with digest pinning, verified publisher signatures, and scanner hits on inert metadata with no code path to execution.",
        severity: "Critical for code execution on load in production; high for poisoned fine-tunes steering behaviour; medium for unpinned revisions from reputable publishers.",
        chains: "Compromised models become ai-agent-hijack at inference; dataset poisoning persists across retrains; hub typosquats mirror package supply chain.",
    ),
    incident_pack!(
        "credential-harvesting-surfaces",
        "Credential Harvesting Surfaces and Secret Sprawl",
        aliases: ["secret sprawl", "leaked api key", "secret in repo history", "credential exposure", "canary token"],
        signals: ["secret scanner hit", "key in ci log", "artifact contains env", "history rewrite needed", "shared service account"],
        surfaces: ["repositories and git history", "CI logs and build artifacts", "container images and layers", "log stores, docs, and tickets", "backups and exports"],
        proof: "Audience proof a secret-shaped value reached unauthorized readers, plus owner confirmation or provider metadata of validity — never by using the found secret. Planted canary tokens prove detection and rotation; closure requires rotation evidence, values redacted throughout.",
        false_positives: "Kill first: revoked or test-mode keys, canary/honeytoken values by design, and scanner hits on hashes or examples with no live credential behind them.",
        severity: "Critical for production cloud or org-admin credentials with broad audience; high for scoped production keys; medium for stale or narrowly scoped secrets still requiring rotation.",
        chains: "Harvested keys fund llmjacking, unlock CI, and turn any foothold into persistence; sprawl is the payload in the largest incident theme.",
    ),
    incident_pack!(
        "deepfake-social-engineering",
        "Deepfake and Social-Engineering Resistance",
        aliases: ["voice clone fraud", "deepfake verification bypass", "executive impersonation", "callback verification", "dual approval bypass"],
        signals: ["urgent payment voice request", "video call authority", "no callback procedure", "single approver transfer", "helpdesk reset by voice"],
        surfaces: ["payment and wire approval flows", "helpdesk identity verification", "executive request channels", "vendor bank-detail changes", "account recovery by phone or video"],
        proof: "Consented tabletop or announced-window process tests showing a request path that completes without callback to a system of record or independent dual approval. Never create cloned media, phishing content, or move real value.",
        false_positives: "Kill first: procedures that look informal but enforce callback and dual approval in the payment system itself, and tabletop hesitation that still ends in verification.",
        severity: "Critical for single-approver high-value transfer paths; high for helpdesk reset by voice alone; medium for missing vendor-change verification with capped amounts.",
        chains: "Impersonation plus credential reset becomes account takeover; urgency framing defeats MFA fatigue controls; fraud proceeds launder through crypto rails.",
    ),
    incident_pack!(
        "exposed-ai-services",
        "Exposed AI Services and Agent Runtimes",
        aliases: ["exposed ollama", "unauthenticated agent runtime", "vector db exposed", "ai admin ui public", "notebook exposed"],
        signals: ["ollama port public", "agent ui no login", "vector database no auth", "jupyter token absent", "model management api open"],
        surfaces: ["model servers and management APIs", "agent runtimes with tool access", "vector databases and document stores", "notebooks and experiment trackers", "AI admin and observability UIs"],
        proof: "Anonymous versus invalid-token differential proving unauthenticated reach, capped at one trivial inference or collection names/counts — no record extraction, no agent tasking, no writes or model downloads.",
        false_positives: "Kill first: intentionally public read-only demos with no data or tools behind them, and front-door auth that the origin also enforces when tested directly.",
        severity: "Critical for unauthenticated agents with tools or private corpora; high for model management or vector data access; medium for inference-only exposure with caps.",
        chains: "Exposed agents are hijack-ready; vector stores leak the corpus RAG was meant to protect; management APIs enable model-supply-chain tampering.",
    ),
    incident_pack!(
        "patch-diffing-defense",
        "Patch Diffing and Variant Analysis Defense",
        aliases: ["patch diffing", "variant analysis", "incomplete patch", "exploit foundry defense", "n day window"],
        signals: ["security patch released", "sibling function unpatched", "vendored copy stale", "backport missing", "regression test absent"],
        surfaces: ["patched functions and their siblings", "vendored and forked copies", "backport branches and artifacts", "encoding and boundary variants", "rollout coverage across fleet"],
        proof: "On authorized code, a pre/post regression-test pair plus a sibling or variant case failing on the patched build in a local environment, with the original case passing as control. No third-party probing or public proof-of-concept ahead of disclosure policy.",
        false_positives: "Kill first: variants blocked by a different layer with test evidence, unreachable siblings, and stale copies that are not shipped or not reachable.",
        severity: "High for reachable incomplete patches in internet-facing code; medium for vendored-copy lag with bounded exposure; low for unreachable variants kept as hardening notes.",
        chains: "Incomplete patches reopen the original class; slow rollout converts a fixed bug into fleet-wide n-day exposure; variant findings feed the class packs.",
    ),
];

/// The 12 coding packs, parent skill `coding-playbooks`. Their `proof`
/// field is the verification gate a change must pass before it is claimed
/// done, and `severity` calibrates defect impact rather than bounty value.
pub static CODING_PACKS: &[KnowledgePack] = &[
    coding_pack!(
        "rust",
        "Rust Engineering",
        aliases: ["rustlang", "cargo", "tokio", "clippy"],
        signals: ["cargo.toml workspace", "borrow checker error", "async fn runtime", "unsafe block", "lifetime annotations", "clippy warning"],
        surfaces: ["crates, modules, and feature flags", "async tasks, channels, and cancellation points", "unsafe and FFI boundaries", "error types and Result propagation", "build scripts and proc macros", "unit, integration, and doc tests"],
        proof: "Verification gate: rustfmt clean, cargo check and clippy with warnings denied on the touched crates, and targeted cargo test runs named in the report. Any new unsafe block carries a SAFETY comment naming the invariant, and no unwrap/expect lands on a request path without a proven infallible reason.",
        false_positives: "Kill first: silencing the borrow checker by cloning everywhere or wrapping in Arc<Mutex<>> by reflex, broad #[allow] attributes hiding clippy findings, blocking calls inside async tasks, and .unwrap() promoted from test code into production paths.",
        severity: "Critical for soundness holes in unsafe code; high for panics or deadlocks on live paths and blocking that starves the async runtime; medium for needless clones and allocations on hot paths; low for idiom and naming.",
        chains: "Ownership redesigns ripple into public APIs and callers; error-type changes force every match site to update; a new dependency feature flag changes build time and binary size for all consumers.",
    ),
    coding_pack!(
        "typescript",
        "TypeScript Engineering",
        aliases: ["ts", "tsconfig", "tsx", "tsc"],
        signals: ["tsconfig strict", "tsc type error", "react props typing", "esm cjs interop", "any cast", "zod schema"],
        surfaces: ["frontend components and hooks", "Node API handlers and middleware", "shared type packages across apps", "bundler and tsconfig configuration", "runtime validation at API boundaries", "vitest and jest test suites"],
        proof: "Verification gate: tsc --noEmit clean under the project's strictness settings, lint clean on touched files, and targeted tests passing. Data crossing a network or storage boundary is validated at runtime (schema or guard), not merely asserted with a type annotation.",
        false_positives: "Kill first: as any and @ts-ignore used to end an argument with the compiler, non-null assertions on values that can be absent, trusting API JSON to match its declared type, and enums or namespaces adopted against the codebase's existing style.",
        severity: "High for runtime crashes and validation gaps on untrusted input that types pretended to cover; medium for type drift between client and server contracts; low for style-level type verbosity.",
        chains: "A shared-type change breaks every consumer at compile time, which is the point — update them in the same change; schema changes pair with api-contracts versioning; bundler config edits alter every page's payload.",
    ),
    coding_pack!(
        "python",
        "Python Engineering",
        aliases: ["py", "cpython", "pip", "venv"],
        signals: ["pyproject.toml", "traceback", "asyncio event loop", "mypy type hints", "django flask fastapi", "requirements.txt"],
        surfaces: ["web handlers and background workers", "CLI scripts and entry points", "data pipelines and ETL jobs", "async tasks and event-loop code", "packaging metadata and dependency pins", "pytest suites and fixtures"],
        proof: "Verification gate: targeted pytest runs named in the report, ruff or the project linter clean on touched files, mypy clean where the project enforces it, and an import smoke test of the package. Async code proves it never blocks the loop on the changed path.",
        false_positives: "Kill first: mutable default arguments, bare except clauses swallowing failures, blocking I/O inside async functions, eval or pickle on untrusted data, and global state mutated by import side effects.",
        severity: "Critical for unsafe deserialization or eval on untrusted input; high for silent data loss behind broad exception handling; medium for event-loop blocking and N+1 query patterns; low for annotation gaps in internal helpers.",
        chains: "A dependency pin change drags transitive versions with it; sync-to-async conversion forces every caller to change; framework upgrades move middleware and ORM behavior under existing code.",
    ),
    coding_pack!(
        "go",
        "Go Engineering",
        aliases: ["golang", "go modules", "goroutine", "gofmt"],
        signals: ["go.mod", "channel deadlock", "context cancellation", "nil interface", "race detector", "unchecked error"],
        surfaces: ["HTTP handlers and middleware", "CLI commands and flags", "worker pools and pipeline stages", "gRPC and RPC services", "shared maps and caches under concurrency", "table-driven tests"],
        proof: "Verification gate: gofmt clean, go vet clean, and go test on the touched packages with the run filter named. Concurrency changes additionally pass the race detector, and every goroutine started has a visible exit path tied to context cancellation.",
        false_positives: "Kill first: ignored error returns, context.Background() substituted inside request handling, goroutines launched with no cancellation or join, writes to nil maps, and interface values compared against nil when they hold typed nils.",
        severity: "High for data races, deadlocks, and goroutine leaks that grow under load; medium for swallowed errors hiding partial failure; low for non-idiomatic naming or package layout.",
        chains: "Context propagation changes thread through every layer of a call tree; interface changes break mocks and implementations together; a new module dependency affects build reproducibility for the whole binary.",
    ),
    coding_pack!(
        "php",
        "PHP Engineering",
        aliases: ["laravel", "composer", "php-fpm", "blade"],
        signals: ["composer.json", "eloquent query", "loose comparison", "superglobals input", "blade template", "php version migration"],
        surfaces: ["controllers and form requests", "Eloquent models, scopes, and queries", "Blade views and components", "queued jobs and scheduled commands", "API resources and transformers", "PHPUnit feature and unit tests"],
        proof: "Verification gate: php -l clean on touched files, targeted PHPUnit runs named in the report, and phpstan or psalm clean at the project's level where configured. Queries on list endpoints are checked for N+1 behavior, and output escaping is verified in every touched view.",
        false_positives: "Kill first: loose == comparison on tokens or hashes, mass assignment without guarded or fillable discipline, unescaped echo of user data in views, tenant scoping applied in the controller but missing in a job or export, and dd/dump left in a path.",
        severity: "Critical for injection or auth comparison flaws; high for cross-tenant data leaks through unscoped queries; medium for N+1 performance cliffs; low for style and docblock drift.",
        chains: "Framework upgrades shift middleware, casting, and queue behavior under existing code; an Eloquent scope change silently widens or narrows every query using it; composer constraint changes move the whole dependency tree.",
    ),
    coding_pack!(
        "java",
        "Java Engineering",
        aliases: ["jvm", "spring boot", "maven", "gradle"],
        signals: ["pom.xml", "spring controller", "nullpointerexception", "jpa hibernate", "executor thread pool", "checked exception"],
        surfaces: ["REST controllers and DTO mapping", "service-layer transaction boundaries", "JPA entities and repositories", "message consumers and batch jobs", "thread pools and async executors", "JUnit and integration test suites"],
        proof: "Verification gate: the module compiles, targeted tests pass via the build tool's test filter named in the report, and transaction behavior is proven by a rollback test when boundaries move. Entities are not exposed directly as API payloads on touched endpoints.",
        false_positives: "Kill first: catch-Exception blocks that swallow and continue, lazy-loading outside a transaction, synchronized blocks around I/O, equals/hashCode broken by mutable entity fields, and Optional used as a field or parameter type.",
        severity: "High for transaction-boundary errors causing partial writes and for deadlocks in shared pools; medium for N+1 fetching and entity leakage into APIs; low for boilerplate and naming.",
        chains: "DTO changes are api-contracts changes for every client; moving a transaction boundary alters atomicity of all writes inside it; dependency version bumps drag the Spring ecosystem alignment with them.",
    ),
    coding_pack!(
        "debugging",
        "Debugging and Root-Cause Analysis",
        aliases: ["root cause analysis", "troubleshooting", "bug hunt", "regression bisect"],
        signals: ["stack trace", "failing test", "intermittent failure", "recent regression", "correlation id", "minimal reproduction"],
        surfaces: ["the entry point where the symptom appears", "logs, metrics, and traces around the failure window", "git history and bisection over suspect changes", "dependency and runtime version differences", "configuration and environment deltas", "data state and fixtures the failure needs"],
        proof: "Verification gate: a minimal reproduction that fails before the fix and passes after, the root cause named in one sentence with the evidence that isolates it, and a regression test added at the level that would have caught it. Symptom disappearance without a cause is not done.",
        false_positives: "Kill first: retries, sleeps, and cache clears that mask timing bugs; blaming the cache or the network without a captured artifact; changing several variables between test runs; and log lines that record the symptom but none of the state that produced it.",
        severity: "Set by user impact and recurrence: data loss and silent corruption outrank loud crashes, and an intermittent failure with no reproduction is high until it is reproducible, whatever its frequency.",
        chains: "A root-cause fix usually wants a regression test and sometimes a guard at the boundary that let bad state in; workarounds left in place become the next incident's camouflage.",
    ),
    coding_pack!(
        "refactoring",
        "Refactoring and Restructuring",
        aliases: ["code cleanup", "extract function", "rename symbol", "dead code removal", "restructure module"],
        signals: ["duplicated logic", "god class", "circular imports", "dead code", "shotgun surgery", "inconsistent naming"],
        surfaces: ["public API and module boundaries", "dependency direction between modules", "every call site of a renamed or moved symbol", "characterization tests pinning current behavior", "feature flags and configuration keys", "serialized names in storage and wire formats"],
        proof: "Verification gate: characterization tests green before and after with no assertion edits smuggled in, mechanical moves separated from semantic changes in the diff, and a caller search proving renamed or deleted symbols have no remaining references, including stringly-typed ones.",
        false_positives: "Kill first: refactoring and feature work mixed in one diff, public APIs renamed as if they were private, abstractions built for a second use case that does not exist, and 'dead' code deleted that is reached by reflection, config, or plugins.",
        severity: "Set by blast radius: a rename touching serialization or config keys can break stored data and deployments; internal-only restructuring with tests pinning behavior is low risk however large the diff.",
        chains: "Renames reach into database columns, JSON fields, environment variables, and dashboards; extracting a module redraws dependency arrows for everything that imported the original.",
    ),
    coding_pack!(
        "testing",
        "Testing Strategy and Test Quality",
        aliases: ["unit tests", "integration tests", "test coverage", "flaky tests", "tdd"],
        signals: ["flaky ci", "missing regression test", "mock heavy suite", "snapshot churn", "slow test suite", "untested edge cases"],
        surfaces: ["unit boundaries around pure logic", "integration tests over database and API", "end-to-end coverage of critical flows", "fixtures, factories, and seed data", "CI pipeline stages and gating", "contract tests between services"],
        proof: "Verification gate: the new or changed test fails on the unfixed code and passes on the fix, runs deterministically without network or wall-clock dependence, and asserts on behavior and outcomes rather than implementation details. Flaky tests are fixed or quarantined with an owner, never retried into silence.",
        false_positives: "Kill first: snapshots approved without reading the diff, mocking the very unit under test, sleep-based synchronization, coverage raised by assertion-free tests, and shared mutable fixtures leaking state between cases.",
        severity: "Set by the defect class that escapes: missing tests around money, auth, and data-migration paths are high; a flaky suite that trains the team to ignore CI is high whatever it covers; cosmetic coverage gaps are low.",
        chains: "Flaky tests erode trust in every other gate; fixture drift silently invalidates integration coverage; contract tests are the early-warning system for api-contracts changes.",
    ),
    coding_pack!(
        "performance",
        "Performance Engineering",
        aliases: ["profiling", "optimization", "latency tuning", "bottleneck analysis"],
        signals: ["p95 latency", "flamegraph profile", "n+1 queries", "memory growth", "cache hit rate", "bundle size"],
        surfaces: ["hot request paths and their handlers", "database queries, indexes, and query plans", "serialization and payload size", "network round trips and fan-out", "allocations and garbage-collection pressure", "startup, build, and cold-start time"],
        proof: "Verification gate: a baseline and an after measurement on the same workload and machine, reported as median and tail (p95) rather than a single average, with the profile hotspot named before optimizing and correctness tests green after. No baseline, no speedup claim.",
        false_positives: "Kill first: optimizing a cold path the profile never flagged, caching that trades correctness for speed without an invalidation story, microbenchmarks unlike production traffic, and averages that hide a worsening tail.",
        severity: "High for user-facing latency, timeouts, and cost that scale with traffic; medium for batch and background throughput; low for one-off scripts and admin tooling. Regressions on the tail outrank wins on the median.",
        chains: "Every cache added is an invalidation problem owned forever; a new index speeds reads and taxes writes; payload cuts ripple into api-contracts for clients parsing the old shape.",
    ),
    coding_pack!(
        "concurrency",
        "Concurrency and Parallelism",
        aliases: ["thread safety", "async concurrency", "lock contention", "data race", "parallel execution"],
        signals: ["shared mutable state", "deadlock hang", "race detector report", "queue backpressure", "thread pool saturation", "async cancellation"],
        surfaces: ["locks, atomics, and lock ordering", "channels, queues, and bounded buffers", "connection and worker pools", "background jobs and schedulers", "request handlers sharing caches", "cancellation and timeout paths"],
        proof: "Verification gate: the invariant stated in one sentence and exercised under parallel load or a race detector, cancellation and timeout paths shown to release resources, and every queue or pool on the changed path bounded with a defined overflow behavior.",
        false_positives: "Kill first: sleep-based synchronization, unbounded task or goroutine spawning per request, inconsistent lock acquisition order, retry storms without backoff or jitter, and shared state 'protected' by convention instead of a mechanism.",
        severity: "Critical for data corruption under races; high for deadlocks and pool exhaustion that wedge the service; medium for contention that only shows at peak load; low for parallelism that is merely not faster.",
        chains: "Backpressure decisions propagate upstream into timeouts and retry policy; lock contention surfaces as latency in the performance profile; cancellation bugs leak connections until pools drain.",
    ),
    coding_pack!(
        "api-contracts",
        "API Contract Design and Evolution",
        aliases: ["openapi", "api schema", "contract testing", "api versioning", "backward compatibility"],
        signals: ["openapi spec drift", "breaking change", "generated sdk", "error shape inconsistent", "pagination contract", "webhook payload change"],
        surfaces: ["request and response schemas", "error codes and error payload shapes", "pagination, filtering, and sorting contracts", "webhook and event payloads", "generated SDKs and client libraries", "versioned routes and deprecation windows"],
        proof: "Verification gate: contract tests on both provider and consumer sides for the changed surface, the schema diff classified as breaking or non-breaking with the reasoning stated, and a migration or deprecation path for anything breaking. Examples in docs are validated against the real schema.",
        false_positives: "Kill first: field renames treated as harmless refactors, optional fields quietly becoming required, error message text clients must parse to branch, undocumented status codes, and spec files edited without the implementation following.",
        severity: "High for breaking changes shipped to external or mobile clients that cannot update in lockstep; medium for internal-only contract drift caught by tests; low for additive, optional, documented extensions.",
        chains: "Schema changes regenerate SDKs and break pinned clients; webhook payload changes break integrations that never call the API; pagination contract changes corrupt sync jobs that assumed stable ordering.",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED_VULNERABILITY_IDS: &[&str] = &[
        "idor",
        "xss",
        "ssrf",
        "sqli",
        "auth",
        "oauth",
        "jwt",
        "graphql",
        "race",
        "business-logic",
        "upload",
        "ssti",
        "xxe",
        "deserialization",
        "cache",
        "cors",
        "subdomain-takeover",
        "csrf",
        "prototype-pollution",
        "path-traversal",
        "command-injection",
        "nosql",
        "websocket",
        "saml",
        "mfa",
        "api",
        "open-redirect",
        "session",
        "account-recovery",
        "headers",
        "ai-agent-hijack",
        "mcp-supply-chain",
        "llm-endpoint-exposure",
        "ci-cd-agent-exploitation",
        "model-supply-chain",
        "credential-harvesting-surfaces",
        "deepfake-social-engineering",
        "exposed-ai-services",
        "patch-diffing-defense",
    ];

    const REQUIRED_CODING_IDS: &[&str] = &[
        "rust",
        "typescript",
        "python",
        "go",
        "php",
        "java",
        "debugging",
        "refactoring",
        "testing",
        "performance",
        "concurrency",
        "api-contracts",
    ];

    #[test]
    fn catalog_has_required_packs_and_family_invariants() {
        assert_eq!(VULNERABILITY_PACKS.len(), 39);
        assert_eq!(CODING_PACKS.len(), 12);
        assert_eq!(all_packs().len(), 51);

        for id in REQUIRED_VULNERABILITY_IDS {
            let pack = pack_by_id(id).unwrap_or_else(|| panic!("missing vulnerability pack {id}"));
            assert_eq!(pack.kind, PackKind::Vulnerability, "{id}");
            assert_eq!(pack.parent_skill, "bugbounty", "{id}");
            assert_eq!(pack.reference, format!("pack-{id}"), "{id}");
            if let Some(playbook) = pack.playbook_reference {
                assert!(playbook.starts_with("hunt-"), "{id}: {playbook}");
            }
        }
        for id in REQUIRED_CODING_IDS {
            let pack = pack_by_id(id).unwrap_or_else(|| panic!("missing coding pack {id}"));
            assert_eq!(pack.kind, PackKind::Coding, "{id}");
            assert_eq!(pack.parent_skill, "coding-playbooks", "{id}");
            assert_eq!(pack.reference, *id, "{id}");
            assert_eq!(pack.playbook_reference, None, "{id}");
        }

        // Playbook names that do not mechanically follow the id.
        assert_eq!(
            pack_by_id("auth").unwrap().playbook_reference,
            Some("hunt-auth-bypass")
        );
        assert_eq!(
            pack_by_id("cache").unwrap().playbook_reference,
            Some("hunt-cache-poisoning")
        );
        assert_eq!(
            pack_by_id("saml").unwrap().playbook_reference,
            Some("hunt-saml-sso")
        );
    }

    #[test]
    fn ids_and_aliases_are_unique_and_disjoint() {
        let mut seen = BTreeSet::new();
        for pack in all_packs() {
            assert!(
                seen.insert(compact(pack.id)),
                "duplicate pack id {}",
                pack.id
            );
        }
        for pack in all_packs() {
            for alias in pack.aliases {
                assert!(
                    seen.insert(compact(alias)),
                    "alias {alias:?} of {} collides with another id or alias",
                    pack.id
                );
            }
        }
    }

    #[test]
    fn every_pack_is_fully_populated() {
        for pack in all_packs() {
            assert!(!pack.title.trim().is_empty(), "{}", pack.id);
            assert!(
                (3..=6).contains(&pack.aliases.len()),
                "{}: {} aliases",
                pack.id,
                pack.aliases.len()
            );
            assert!(
                (4..=6).contains(&pack.signals.len()),
                "{}: {} signals",
                pack.id,
                pack.signals.len()
            );
            assert!(
                (4..=6).contains(&pack.surfaces.len()),
                "{}: {} surfaces",
                pack.id,
                pack.surfaces.len()
            );
            for (field, value) in [
                ("proof", pack.proof),
                ("false_positives", pack.false_positives),
                ("severity", pack.severity),
                ("chains", pack.chains),
            ] {
                assert!(
                    value.trim().len() >= 40,
                    "{}: {field} is too thin to be class-specific",
                    pack.id
                );
            }
        }
    }

    #[test]
    fn pack_by_id_folds_case_underscores_and_spaces() {
        assert_eq!(pack_by_id("BOLA").unwrap().id, "idor");
        assert_eq!(pack_by_id("Business Logic").unwrap().id, "business-logic");
        assert_eq!(pack_by_id("business_logic").unwrap().id, "business-logic");
        assert_eq!(pack_by_id("pack-ssrf").unwrap().id, "ssrf");
        assert_eq!(pack_by_id("API Contracts").unwrap().id, "api-contracts");
        assert!(pack_by_id("").is_none());
        assert!(pack_by_id("not-a-real-class").is_none());
    }

    #[test]
    fn load_instruction_uses_skill_manage_convention() {
        assert_eq!(
            pack_by_id("ssrf").unwrap().load_instruction(),
            "skill_manage action=read, name=\"bugbounty\", reference=\"pack-ssrf\""
        );
        assert_eq!(
            pack_by_id("ssrf").unwrap().playbook_load_instruction(),
            Some(
                "skill_manage action=read, name=\"bugbounty\", reference=\"hunt-ssrf\"".to_string()
            )
        );
        assert_eq!(
            pack_by_id("rust").unwrap().load_instruction(),
            "skill_manage action=read, name=\"coding-playbooks\", reference=\"rust\""
        );
        assert_eq!(
            pack_by_id("rust").unwrap().playbook_load_instruction(),
            None
        );
    }

    #[test]
    fn search_ranks_named_classes_first() {
        let hits = search_packs("bola", 5);
        assert_eq!(hits.first().map(|hit| hit.pack.id), Some("idor"));
        assert!(hits[0].score >= 100, "exact alias: {}", hits[0].score);
        assert!(
            hits[0].matched_on.contains("bola"),
            "{}",
            hits[0].matched_on
        );

        let hits = search_packs("check the api for bola on invoice downloads", 5);
        assert_eq!(hits.first().map(|hit| hit.pack.id), Some("idor"));

        let hits = search_packs("tokio cargo async runtime is blocking", 5);
        assert_eq!(hits.first().map(|hit| hit.pack.id), Some("rust"));

        let hits = search_packs("webhook test endpoint fetches a url fetch parameter", 5);
        assert_eq!(hits.first().map(|hit| hit.pack.id), Some("ssrf"));
    }

    #[test]
    fn incident_packs_resolve_and_rank() {
        assert_eq!(
            pack_by_id("prompt injection").unwrap().id,
            "ai-agent-hijack"
        );
        assert_eq!(
            pack_by_id("pack-mcp-supply-chain").unwrap().id,
            "mcp-supply-chain"
        );
        assert_eq!(
            pack_by_id("llmjacking").unwrap().id,
            "llm-endpoint-exposure"
        );
        for (query, want) in [
            (
                "github actions pull_request_target secret",
                "ci-cd-agent-exploitation",
            ),
            ("malicious model pickle weights", "model-supply-chain"),
            (
                "leaked api key in repo history",
                "credential-harvesting-surfaces",
            ),
            (
                "voice clone payment callback",
                "deepfake-social-engineering",
            ),
            ("exposed ollama no auth", "exposed-ai-services"),
            ("incomplete patch variant sibling", "patch-diffing-defense"),
        ] {
            let hits = search_packs(query, 5);
            assert!(
                hits.iter().any(|hit| hit.pack.id == want),
                "{query} should surface {want}: {:?}",
                hits.iter().map(|hit| hit.pack.id).collect::<Vec<_>>()
            );
        }
        // Incident packs carry no hunt playbook; the pack body is the method.
        assert_eq!(
            pack_by_id("ai-agent-hijack").unwrap().playbook_reference,
            None
        );
    }

    #[test]
    fn search_is_deterministic_bounded_and_omits_zero_scores() {
        let query = "graphql node id lookup returns other tenant invoices";
        let first: Vec<(&str, u32)> = search_packs(query, 6)
            .iter()
            .map(|hit| (hit.pack.id, hit.score))
            .collect();
        let second: Vec<(&str, u32)> = search_packs(query, 6)
            .iter()
            .map(|hit| (hit.pack.id, hit.score))
            .collect();
        assert_eq!(first, second);
        assert!(first.iter().all(|(_, score)| *score > 0));
        // Score descending, id ascending within a tie.
        for pair in first.windows(2) {
            assert!(
                pair[0].1 > pair[1].1 || (pair[0].1 == pair[1].1 && pair[0].0 < pair[1].0),
                "ordering violated: {pair:?}"
            );
        }

        assert_eq!(search_packs(query, 2).len(), 2);
        assert!(search_packs(query, 0).is_empty());
        assert!(search_packs("", 5).is_empty());
        assert!(search_packs("zxqvbn wkjhg", 5).is_empty());
    }

    #[test]
    fn brief_carries_proof_guards_and_load_lines() {
        let brief = pack_brief(
            "hunt ssrf in the webhook importer",
            "link preview fetches arbitrary urls",
            3,
            8192,
        );
        assert!(brief.contains("pack-ssrf"), "{brief}");
        assert!(brief.contains(pack_by_id("ssrf").unwrap().proof), "{brief}");
        assert!(
            brief.contains(pack_by_id("ssrf").unwrap().false_positives),
            "{brief}"
        );
        assert!(
            brief.contains("skill_manage action=read, name=\"bugbounty\", reference=\"pack-ssrf\""),
            "{brief}"
        );
        assert!(brief.contains("hunt-ssrf"), "{brief}");
        assert!(brief.len() <= 8192);
    }

    #[test]
    fn brief_is_empty_without_hits_and_respects_byte_budget() {
        assert!(pack_brief("zxqvbn wkjhg", "", 3, 8192).is_empty());
        assert!(pack_brief("ssrf webhook", "", 0, 8192).is_empty());
        assert!(pack_brief("ssrf webhook", "", 3, 0).is_empty());

        for budget in [64, 256, 1024, 4096] {
            let brief = pack_brief(
                "ssrf xss idor graphql jwt oauth race upload",
                "webhook invoice token",
                8,
                budget,
            );
            assert!(
                brief.len() <= budget,
                "budget {budget}, got {} bytes",
                brief.len()
            );
        }
    }

    #[test]
    fn catalog_contains_no_out_of_scope_terms() {
        const FORBIDDEN: &[&str] = &[
            "command and control",
            "post-exploitation",
            "post exploitation",
            "jailbreak",
            "doxx",
        ];
        for pack in all_packs() {
            let mut text = String::new();
            text.push_str(pack.id);
            text.push_str(pack.title);
            for field in pack
                .aliases
                .iter()
                .chain(pack.signals.iter())
                .chain(pack.surfaces.iter())
            {
                text.push_str(field);
            }
            text.push_str(pack.proof);
            text.push_str(pack.false_positives);
            text.push_str(pack.severity);
            text.push_str(pack.chains);
            let lowered = text.to_lowercase();
            for term in FORBIDDEN {
                assert!(
                    !lowered.contains(term),
                    "{} contains out-of-scope term {term:?}",
                    pack.id
                );
            }
        }
    }
}
