//! The artifact-exposure sweep: what to ask for, in what order, and what a hit
//! actually proves.
//!
//! The checklist class (`exposure-artifacts`) names the *class*. This module
//! names the requests. It exists because the class is unusually easy to record
//! as "tried" without doing anything: a directory brute-force produces a wall of
//! 404s and a couple of 403s, and both look like work. The paths that actually
//! leak — a stale `app.js.bak`, an `/actuator/env`, a Firebase database with open
//! rules — are a specific, small, ordered set that a generic wordlist buries.
//!
//! Three properties matter more than breadth:
//!
//! * **Each entry states what a hit proves.** A `200` on `/admin` proves nothing
//!   (it is a surface, not a leak). A `200` on `/actuator/heapdump` with a
//!   `Content-Disposition` proves a memory dump is downloadable. The
//!   [`ExposureProof`] on each entry is what keeps the finding honest.
//! * **A denial is not a negative.** `401`/`403` on an exposure path is the exact
//!   condition [`super::access_bypass`] exists for: the ladder must run before
//!   the path may be recorded as closed. [`ExposurePath::denial_requires_ladder`]
//!   marks the entries where a denial is especially likely to be a
//!   normalisation gap rather than a real control.
//! * **The high-value entries come first.** An open Firebase database or a
//!   readable `.git/config` is worth more than ninety permutations of `backup`.
//!   [`ordered_for_sweep`] sorts by [`ExposureValue`] so a truncated sweep still
//!   covered what mattered.
//!
//! Nothing here sends a request, and nothing here decides authorization: the
//! probe layer gates every target through scope first.

use serde::{Deserialize, Serialize};

/// How much a confirmed hit is worth, which sets sweep order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureValue {
    /// Credentials, a full database, or a memory dump: direct compromise path.
    Critical,
    /// Source, secrets, internal topology, or valid tokens.
    High,
    /// Version and stack disclosure, authenticated-console presence.
    Medium,
    /// Metadata that is usually public by design but still worth confirming.
    Low,
}

/// What a successful response to this path establishes.
///
/// The distinction that matters: reachability is not a leak. A path that
/// answers `200` with a login form is a *surface*; a path that returns file
/// content is a *leak*. Every variant names which it is, so an observation
/// cannot be promoted by vibes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureProof {
    /// Answers with a login/console page: record as a surface, not a finding.
    SurfaceOnly,
    /// Returns file bytes or a directory index: a real artifact exposure.
    ArtifactRetrievable,
    /// Returns structured data records (a database with open rules).
    DataReadable,
    /// Returns version, path, config or environment detail.
    DetailDisclosure,
    /// Returns a script/JSON document whose contents need separate inspection.
    DocumentRetrievable,
}

impl ExposureProof {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SurfaceOnly => "surface_only",
            Self::ArtifactRetrievable => "artifact_retrievable",
            Self::DataReadable => "data_readable",
            Self::DetailDisclosure => "detail_disclosure",
            Self::DocumentRetrievable => "document_retrievable",
        }
    }

    /// Does a hit at this path, by itself, establish an exposure finding?
    ///
    /// `SurfaceOnly` never does: a reachable console is a new surface to test,
    /// and reporting it as an exposure is the classic false positive this
    /// module is written to prevent.
    pub fn is_finding_on_hit(self) -> bool {
        !matches!(self, Self::SurfaceOnly)
    }
}

/// One exposure path and what it would prove.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposurePath {
    /// Path to request, without a leading host.
    pub path: &'static str,
    /// Which sub-family it belongs to (`backup`, `vcs`, `env`, `config`,
    /// `container`, `console`, `docs`, `listing`, `sourcemap`, `store`, `php`).
    pub family: &'static str,
    pub value: ExposureValue,
    pub proof: ExposureProof,
    /// One line: what a hit means and what to do next.
    pub on_hit: &'static str,
}

impl ExposurePath {
    /// Should a `401`/`403` here run the access-bypass ladder before the path is
    /// recorded as closed?
    ///
    /// True for every entry: a denial on a path that is *supposed* to be
    /// unreachable is exactly the case where a front-end ACL and a backend route
    /// can disagree. Callers use this to enforce the rule instead of relying on
    /// memory.
    pub fn denial_requires_ladder(&self) -> bool {
        true
    }
}

/// The shipped catalogue.
///
/// Deliberately explicit rather than generated: every entry is a path that has
/// leaked in the wild, and the ordering information ([`ExposureValue`]) is the
/// part a wordlist cannot carry.
pub const CATALOG: &[ExposurePath] = &[
    // --- AI services (incident-pattern coverage; ai_surface.rs) ----------
    // Scope-gated like every entry: the probe layer checks the grant
    // before any of these paths is requested. Model lists and
    // handshakes are surfaces; unauthenticated inference/tool calls
    // are the finding, proven separately.
    ExposurePath {
        path: "/api/tags",
        family: "ai",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Ollama native API answering: model inventory disclosed; test unauthenticated inference separately (exposed-llm-endpoint).",
    },
    ExposurePath {
        path: "/api/generate",
        family: "ai",
        value: ExposureValue::Critical,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "Ollama generate endpoint reachable: an unauthenticated completion response is the exposed-llm-endpoint proof, reachability alone is not.",
    },
    ExposurePath {
        path: "/v1/models",
        family: "ai",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "OpenAI-compatible model list (vLLM/local gateway): inventory disclosed; check whether inference requires auth and whether quota is enforced.",
    },
    ExposurePath {
        path: "/v1/chat/completions",
        family: "ai",
        value: ExposureValue::Critical,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "Chat completions endpoint reachable: unauthenticated completion is the proof; count quota enforcement separately (llm-quota-abuse).",
    },
    ExposurePath {
        path: "/mcp",
        family: "ai",
        value: ExposureValue::High,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "MCP endpoint reachable: initialize/tools-list trust and tool-call authorization are the mcp-server-trust test, the handshake alone is not.",
    },
    ExposurePath {
        path: "/.well-known/mcp.json",
        family: "ai",
        value: ExposureValue::Medium,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "MCP discovery document: server/tool inventory for the trust-boundary test.",
    },
    ExposurePath {
        path: "/openapi.json",
        family: "ai",
        value: ExposureValue::Medium,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "API schema often enumerates agent/chat/RAG endpoints and their auth requirements; map AI-feature authorization from it.",
    },
    // --- credential and data stores: the highest consequence first ----------
    ExposurePath {
        path: "/.env",
        family: "env",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Environment file: read for DB/API credentials, then verify one key with the least-privilege read it permits.",
    },
    ExposurePath {
        path: "/.env.bak",
        family: "env",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Backed-up environment file; often holds the credentials the live .env rotated away from.",
    },
    ExposurePath {
        path: "/.git/config",
        family: "vcs",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "VCS config exposes remotes and credentials; then recover objects to read full source history.",
    },
    ExposurePath {
        path: "/.git/HEAD",
        family: "vcs",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Git directory is served; dump objects and reconstruct source, including deleted secrets.",
    },
    ExposurePath {
        path: "/.svn/entries",
        family: "vcs",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Subversion metadata; recover repository content and paths.",
    },
    ExposurePath {
        path: "/.hg/requires",
        family: "vcs",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Mercurial metadata; recover repository content.",
    },
    // --- database and store backends ---------------------------------------
    ExposurePath {
        path: "/__/firebase/init.json",
        family: "store",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Firebase Hosting init: project id, API key and database URL; then test <project>.firebaseio.com/.json for open rules on the project host (a different origin, so confirm it is in scope).",
    },
    ExposurePath {
        path: "/firebase.json",
        family: "store",
        value: ExposureValue::Low,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Firebase config: extract project id and database URL, then test /.json on that host.",
    },
    ExposurePath {
        path: "/.s3cfg",
        family: "config",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "S3 client credentials; verify with a list call on the permitted bucket only.",
    },
    ExposurePath {
        path: "/aws/credentials",
        family: "config",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "AWS credentials file; verify identity with the least-privilege call before any further use.",
    },
    // --- runtime consoles and diagnostics ----------------------------------
    ExposurePath {
        path: "/actuator/env",
        family: "console",
        value: ExposureValue::Critical,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Spring environment: property sources often include datasource passwords and API keys.",
    },
    ExposurePath {
        path: "/actuator/heapdump",
        family: "console",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Heap dump: downloadable memory. Take only the size and a header as evidence, never the dump.",
    },
    ExposurePath {
        path: "/actuator",
        family: "console",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Actuator index: enumerate the exposed endpoints, then re-test the sensitive ones.",
    },
    ExposurePath {
        path: "/actuator/mappings",
        family: "console",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Every route the app serves, including unlinked internal ones: this is the route table for authz testing.",
    },
    ExposurePath {
        path: "/actuator/configprops",
        family: "console",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Resolved configuration properties, frequently secret-bearing.",
    },
    ExposurePath {
        path: "/actuator/threaddump",
        family: "console",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Thread dump: internal class names, library versions and file paths.",
    },
    ExposurePath {
        path: "/metrics",
        family: "console",
        value: ExposureValue::Low,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Metrics endpoint: request counts and route names; useful for mapping, rarely a finding alone.",
    },
    ExposurePath {
        path: "/phpinfo.php",
        family: "php",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "phpinfo: absolute paths, DB hostnames, env vars and loaded modules.",
    },
    ExposurePath {
        path: "/phpinfo",
        family: "php",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "phpinfo without extension; same disclosure.",
    },
    ExposurePath {
        path: "/server-status",
        family: "console",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Apache server-status: live request URLs, client IPs and worker state.",
    },
    ExposurePath {
        path: "/server-info",
        family: "console",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Apache server-info: modules, version and configuration paths.",
    },
    // --- CI/CD and monitoring consoles ------------------------------------
    ExposurePath {
        path: "/jenkins/script",
        family: "console",
        value: ExposureValue::Critical,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "Jenkins script console reachable: a surface with code execution behind it. Do not execute; record access only.",
    },
    ExposurePath {
        path: "/jenkins/api/json",
        family: "console",
        value: ExposureValue::High,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Jenkins API: job names and build metadata; check for anonymous build triggering separately.",
    },
    ExposurePath {
        path: "/grafana/api/health",
        family: "console",
        value: ExposureValue::Low,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Grafana version disclosure; check /api/dashboards and default-credential exposure separately.",
    },
    ExposurePath {
        path: "/grafana/api/dashboards/home",
        family: "console",
        value: ExposureValue::Medium,
        proof: ExposureProof::DetailDisclosure,
        on_hit: "Grafana dashboard metadata; anonymous access here leaks monitoring topology.",
    },
    // --- API documentation ------------------------------------------------
    ExposurePath {
        path: "/swagger-ui.html",
        family: "docs",
        value: ExposureValue::Medium,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "Swagger UI: the full API surface is a map for authz testing, not a finding by itself.",
    },
    ExposurePath {
        path: "/swagger-ui/index.html",
        family: "docs",
        value: ExposureValue::Medium,
        proof: ExposureProof::SurfaceOnly,
        on_hit: "Swagger UI (newer path): same as above.",
    },
    ExposurePath {
        path: "/v3/api-docs",
        family: "docs",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "OpenAPI document: every route, parameter and schema, including internal and deprecated ones.",
    },
    ExposurePath {
        path: "/swagger.json",
        family: "docs",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "OpenAPI/Swagger document: full route inventory.",
    },
    ExposurePath {
        path: "/openapi.json",
        family: "docs",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "OpenAPI document: full route inventory.",
    },
    ExposurePath {
        path: "/api-docs",
        family: "docs",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "API documentation: route inventory.",
    },
    // --- container and deployment descriptors -----------------------------
    ExposurePath {
        path: "/docker-compose.yml",
        family: "container",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Compose file: service topology, images, volumes and frequently inline credentials.",
    },
    ExposurePath {
        path: "/docker-compose.yaml",
        family: "container",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Compose file: same disclosure.",
    },
    ExposurePath {
        path: "/Dockerfile",
        family: "container",
        value: ExposureValue::Medium,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Dockerfile: base image versions, build secrets passed as ARG, internal package feeds.",
    },
    ExposurePath {
        path: "/.dockerignore",
        family: "container",
        value: ExposureValue::Low,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Ignore list: reveals what is in the build context, including secrets it failed to exclude.",
    },
    ExposurePath {
        path: "/.htaccess",
        family: "config",
        value: ExposureValue::Medium,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Apache config: rewrite rules and protected-path definitions, i.e. what the ACL intends.",
    },
    ExposurePath {
        path: "/.DS_Store",
        family: "config",
        value: ExposureValue::Low,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "macOS metadata: file and directory names, which reveal unlinked paths.",
    },
    ExposurePath {
        path: "/config.json",
        family: "config",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Client/runtime config: API base URLs, keys and feature flags.",
    },
    ExposurePath {
        path: "/config.yml",
        family: "config",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "YAML config: service endpoints and credentials.",
    },
    ExposurePath {
        path: "/web.config",
        family: "config",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "IIS config: connection strings and app settings.",
    },
    ExposurePath {
        path: "/wp-config.php.bak",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "WordPress config backup: DB credentials in plaintext.",
    },
    // --- backups and dumps -------------------------------------------------
    ExposurePath {
        path: "/backup.sql",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "SQL dump: read the header and one table name as evidence; do not download the corpus.",
    },
    ExposurePath {
        path: "/database.sql",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "SQL dump: same handling as above.",
    },
    ExposurePath {
        path: "/dump.sql",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "SQL dump: same handling as above.",
    },
    ExposurePath {
        path: "/backup.zip",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Archive of the application: source and secrets. Confirm the content type only.",
    },
    ExposurePath {
        path: "/backup.tar.gz",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Archive of the application: same handling.",
    },
    ExposurePath {
        path: "/www.zip",
        family: "backup",
        value: ExposureValue::Critical,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Webroot archive: full source disclosure.",
    },
    ExposurePath {
        path: "/.index.php.swp",
        family: "backup",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Editor swap file: recoverable source of the file being edited.",
    },
    ExposurePath {
        path: "/index.php~",
        family: "backup",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Editor backup: full source of the live file.",
    },
    ExposurePath {
        path: "/index.php.bak",
        family: "backup",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "File backup: source of a live script, often predating a security fix.",
    },
    ExposurePath {
        path: "/index.php.old",
        family: "backup",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Rotated file: source, frequently with the vulnerability the current file fixed.",
    },
    // --- client source maps ------------------------------------------------
    ExposurePath {
        path: "/static/js/main.js.map",
        family: "sourcemap",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Source map: recover original source, internal endpoints and any keys inlined at build time.",
    },
    ExposurePath {
        path: "/main.js.map",
        family: "sourcemap",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Source map: same as above.",
    },
    ExposurePath {
        path: "/app.js.map",
        family: "sourcemap",
        value: ExposureValue::High,
        proof: ExposureProof::DocumentRetrievable,
        on_hit: "Source map: same as above.",
    },
    // --- directory listings ------------------------------------------------
    ExposurePath {
        path: "/backup/",
        family: "listing",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Directory listing: the file names are the evidence, and they name the next artifacts to fetch.",
    },
    ExposurePath {
        path: "/files/",
        family: "listing",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Directory listing of user or exported files.",
    },
    ExposurePath {
        path: "/uploads/",
        family: "listing",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Upload listing: path for stored-file access and upload-abuse chains.",
    },
    ExposurePath {
        path: "/logs/",
        family: "listing",
        value: ExposureValue::High,
        proof: ExposureProof::ArtifactRetrievable,
        on_hit: "Log listing: tokens, session ids and internal paths in request logs.",
    },
];

/// Every path in the catalogue whose family matches.
pub fn by_family(family: &str) -> Vec<&'static ExposurePath> {
    CATALOG.iter().filter(|p| p.family == family).collect()
}

/// The catalogue ordered for a sweep: highest value first, then stable by path.
///
/// A sweep that runs out of budget must have covered the entries that matter, so
/// ordering is part of the contract rather than a display detail.
pub fn ordered_for_sweep() -> Vec<&'static ExposurePath> {
    let mut paths: Vec<&'static ExposurePath> = CATALOG.iter().collect();
    // `ExposureValue` is ordered Critical < High < Medium < Low, so ascending
    // value order puts the most valuable first.
    paths.sort_by(|a, b| a.value.cmp(&b.value).then_with(|| a.path.cmp(b.path)));
    paths
}

/// The families present in the catalogue, for a coverage line.
pub fn families() -> Vec<&'static str> {
    let mut seen = Vec::new();
    for path in CATALOG {
        if !seen.contains(&path.family) {
            seen.push(path.family);
        }
    }
    seen
}

/// A refused (`401`/`403`) exposure path that must not be recorded as closed
/// until the bypass ladder has run.
///
/// This is the type the executor and the agent path share, so "403 is not a
/// negative" is enforced by the data rather than by remembering to check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedExposure {
    /// The path that answered 401/403.
    pub path: String,
    /// The status observed.
    pub status: u16,
    /// Ladder targets worth trying before this path may be closed.
    pub ladder: Vec<String>,
}

/// Build the refusal record for a path that answered `401` or `403`.
///
/// Returns `None` for any other status: only a denial creates the obligation.
/// The ladder is generated from the path alone, so it is available even when no
/// request has yet been attempted against the variant.
pub fn refusal(path: &str, status: u16) -> Option<RefusedExposure> {
    if !matches!(status, 401 | 403) {
        return None;
    }
    let ladder = super::access_bypass::bypass_ladder(path)
        .into_iter()
        .map(|variant| variant.target)
        .collect();
    Some(RefusedExposure {
        path: path.to_string(),
        status,
        ladder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_requested_family_is_present() {
        // The operator's list, one family at a time. A missing family means the
        // sweep silently skips a whole class of artifact.
        for family in [
            "backup",
            "vcs",
            "env",
            "config",
            "container",
            "console",
            "docs",
            "listing",
            "sourcemap",
            "store",
            "php",
        ] {
            assert!(
                !by_family(family).is_empty(),
                "family `{family}` has no paths"
            );
        }
    }

    #[test]
    fn the_specific_artifacts_named_are_covered() {
        let paths: Vec<&str> = CATALOG.iter().map(|p| p.path).collect();
        for expected in [
            "/.env",
            "/.git/HEAD",
            "/actuator/env",
            "/actuator/heapdump",
            "/swagger.json",
            "/v3/api-docs",
            "/docker-compose.yml",
            "/phpinfo.php",
            "/jenkins/script",
            "/grafana/api/health",
            "/backup.sql",
            "/main.js.map",
            "/.DS_Store",
            "/.htaccess",
            "/backup/",
            "/__/firebase/init.json",
        ] {
            assert!(
                paths.contains(&expected),
                "missing {expected} from catalogue"
            );
        }
        // Swap-file / editor backup coverage, which is the easiest to forget.
        assert!(paths.iter().any(|p| p.ends_with(".swp")));
        assert!(
            paths.iter().any(|p| p.ends_with('~')),
            "editor backup with a tilde is a real leak"
        );
    }

    #[test]
    fn a_console_is_a_surface_and_a_dump_is_a_finding() {
        // The distinction that prevents the classic false positive.
        let jenkins = CATALOG
            .iter()
            .find(|p| p.path == "/jenkins/script")
            .expect("jenkins entry");
        assert_eq!(jenkins.proof, ExposureProof::SurfaceOnly);
        assert!(
            !jenkins.proof.is_finding_on_hit(),
            "reachable script console is a surface to test, not an exposure finding"
        );
        let heapdump = CATALOG
            .iter()
            .find(|p| p.path == "/actuator/heapdump")
            .expect("heapdump entry");
        assert!(heapdump.proof.is_finding_on_hit());
        let env = CATALOG
            .iter()
            .find(|p| p.path == "/.env")
            .expect(".env entry");
        assert!(env.proof.is_finding_on_hit());
    }

    #[test]
    fn the_sweep_orders_the_high_consequence_paths_first() {
        let ordered = ordered_for_sweep();
        assert_eq!(ordered.len(), CATALOG.len());
        assert_eq!(ordered[0].value, ExposureValue::Critical);
        let first_critical = ordered
            .iter()
            .position(|p| p.value != ExposureValue::Critical)
            .unwrap_or(ordered.len());
        assert!(
            first_critical > 0,
            "the highest-value entries must come first"
        );
        // Value never decreases across the ordering.
        let mut previous = ExposureValue::Critical;
        for path in &ordered {
            assert!(
                path.value >= previous,
                "ordering regressed at {}",
                path.path
            );
            previous = path.value;
        }
    }

    #[test]
    fn a_denial_creates_a_ladder_and_a_success_does_not() {
        let refused = refusal("/admin", 403).expect("403 is a denial");
        assert_eq!(refused.status, 403);
        assert!(
            !refused.ladder.is_empty(),
            "a 403 must carry ladder targets before the path can be closed"
        );
        assert!(refused.ladder.iter().any(|t| t == "/admin/"));
        assert!(refused.ladder.iter().any(|t| t == "/ADMIN"));

        assert!(refusal("/admin", 401).is_some(), "401 is a denial too");
        assert!(refusal("/.env", 200).is_none(), "a 200 is not a denial");
        assert!(refusal("/.env", 404).is_none(), "a 404 is not a denial");
    }

    #[test]
    fn every_path_has_an_on_hit_instruction() {
        for path in CATALOG {
            assert!(
                !path.on_hit.trim().is_empty(),
                "{} has no on-hit guidance",
                path.path
            );
            assert!(
                path.denial_requires_ladder(),
                "{} must require the ladder on denial",
                path.path
            );
            assert!(path.path.starts_with('/'), "{} is not a path", path.path);
        }
    }
}
