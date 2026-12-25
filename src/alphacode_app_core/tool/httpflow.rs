use super::{Tool, ToolContext, ToolOutput};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use url::Url;

const MAX_RESPONSE_SIZE: usize = 5 * 1024 * 1024; // 5MB
const MAX_REQUEST_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_RACE_REQUEST_BODY_BYTES: usize = 1024 * 1024;
const MAX_HTTPFLOW_SESSION_ORIGINS: usize = 1_024;
const MAX_SESSION_COOKIES: usize = 512;
const MAX_AUTH_TOKEN_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 10;

/// Total time budget for one `request` call, across the whole redirect
/// chain. `timeout` used to be re-armed per hop, so a 10-hop chain at
/// the 120s cap could block a turn for ~20 minutes. `0`/unset means the
/// 60s default, as before.
fn request_timeout_budget(timeout: Option<u64>) -> std::time::Duration {
    let secs = match timeout {
        Some(0) | None => 60,
        Some(n) => n.min(120),
    };
    std::time::Duration::from_secs(secs)
}

/// Budget left before `deadline` at `now`; `None` once it has passed
/// (or is exactly exhausted — a zero-length hop can only fail).
fn remaining_budget(
    deadline: std::time::Instant,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    deadline
        .checked_duration_since(now)
        .filter(|left| !left.is_zero())
}

/// Bounds for one `import_cookies` call. A browser's full cookie
/// store runs to thousands of entries across every domain; an import
/// is a target-domain capture, so anything past these bounds is the
/// unfiltered store leaking in, not a session seed.
const MAX_IMPORTED_COOKIES: usize = 200;
const MAX_IMPORTED_COOKIE_HEADER_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMPORTED_COOKIE_NAME_LEN: usize = 256;
const MAX_IMPORTED_COOKIE_VALUE_LEN: usize = 8192;

async fn read_response_body(mut response: reqwest::Response) -> Result<String> {
    // Reserve from Content-Length (capped at the size limit) so a
    // multi-megabyte body does not grow by repeated reallocation
    // and copying; the limit check below is unchanged.
    let reserve = response
        .content_length()
        .map(|len| (len as usize).min(MAX_RESPONSE_SIZE))
        .unwrap_or(0);
    let mut body = Vec::with_capacity(reserve);
    while let Some(chunk) = response
        .chunk()
        .await
        .context("Failed to read response body")?
    {
        if chunk.len() > MAX_RESPONSE_SIZE.saturating_sub(body.len()) {
            anyhow::bail!("Response exceeds the {} byte limit", MAX_RESPONSE_SIZE);
        }
        body.extend_from_slice(&chunk);
    }
    // Valid UTF-8 (the overwhelming case) moves into the String
    // with no copy; lossy conversion is the fallback and produces
    // exactly what `from_utf8_lossy` produced before.
    Ok(match String::from_utf8(body) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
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

/// Shared cookie jar across requests in a session.
type CookieJar = Arc<RwLock<HashMap<String, String>>>;
type CookieSessions = HashMap<(String, String, String), CookieJar>;
type SessionObservations = HashMap<(String, String, String), SessionObservation>;
type DomainCookies = HashMap<(String, String), Vec<DomainCookie>>;
/// Stored auth headers: (owner, session, origin) -> (header name, value).
type AuthHeaderStore = HashMap<(String, String, String), (String, String)>;

/// What the last exchange in one (owner, session, origin) actually did to the
/// session, in a form that can be reported safely.
///
/// The jar stores values; this stores *metadata about* those values — which
/// names arrived, which ones changed — and the previous status code. A live
/// hunt concluded "both sessions are the same user" because a 401 was read as
/// a permission decision when it was really a cookie that had already been
/// replaced. Names and booleans cost a few tokens; values cost the transcript.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SessionObservation {
    /// Cookie names carried by the most recent response's `Set-Cookie`.
    last_set_cookie_names: Vec<String>,
    /// Those names whose value *differed* from the one already in the jar —
    /// i.e. the session was re-issued, not merely extended.
    last_rotated_names: Vec<String>,
    /// Status of the previous response on this origin. A 401/403 immediately
    /// after a 2xx is a session transition, not a new authorization answer.
    previous_status: Option<u16>,
    /// Whether the previous request carried a credential (a session cookie or
    /// a stored `set_auth` header). A 2xx→401/403 drop only means "the session
    /// expired" when the earlier request was actually credentialed; otherwise
    /// it is an ordinary access decision about the object.
    previous_was_credentialed: bool,
    /// Cached identity string for this session, filled by `show_cookies` with
    /// `identity_url`. Fetched once and reused so an identity check is one
    /// request, not one per status call.
    identity: Option<String>,
    /// The URL the cached identity came from, so a stale cache is obvious.
    identity_source: Option<String>,
}

/// A cookie imported with an explicit `Domain` attribute.
///
/// `import_cookies` used to bind every capture to the single origin of `url`,
/// so a cookie captured for `.infomaniak.com` silently failed to attach on
/// `kdrive.infomaniak.com` — the operator had done the right thing and the
/// tool threw it away. Honouring the `Domain` attribute is what makes a
/// cross-subdomain capture usable.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct DomainCookie {
    name: String,
    value: String,
    /// Leading-dot or bare domain, matched per the cookie `Domain` rule:
    /// exact host, or any subdomain of it.
    domain: String,
}

impl DomainCookie {
    /// RFC 6265 domain matching: the host is the domain, or a subdomain of it.
    fn matches_host(&self, host: &str) -> bool {
        let domain = self.domain.trim_start_matches('.');
        let host = host.trim_start_matches('.');
        if domain.is_empty() {
            return false;
        }
        host == domain
            || (host.len() > domain.len()
                && host.ends_with(domain)
                && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
    }
}

pub struct HttpFlowTool {
    client: reqwest::Client,
    sessions: Arc<RwLock<CookieSessions>>,
    /// Per-(owner, session, origin) exchange observations (see
    /// [`SessionObservation`]). Separate from the jar so the jar stays the one
    /// place a cookie value lives.
    observations: Arc<RwLock<SessionObservations>>,
    /// Cookies captured with a `Domain` attribute, kept per (owner, session)
    /// and attached to every matching host rather than one origin.
    domain_cookies: Arc<RwLock<DomainCookies>>,
    /// Stored auth headers per (owner, session, origin): header name and
    /// full header value. Set once via `set_auth` — from a file, so the
    /// credential never has to be re-typed — and attached automatically
    /// to same-origin requests in the session. This exists because an
    /// agent that round-trips a ~700-character bearer token through
    /// shell text mangles it (the v1.1.36 skills-test run lost its whole
    /// admin path to three "invalid signature" retries): credentials
    /// are referenced by session, never re-transcribed.
    auth_headers: Arc<RwLock<AuthHeaderStore>>,
    /// Owners whose persisted identities have been loaded (once per
    /// process), owners with unpersisted identity changes, and when
    /// each owner's restored snapshot was saved. See identity_store.
    loaded_owners: Arc<RwLock<std::collections::HashSet<String>>>,
    dirty_owners: Arc<RwLock<std::collections::HashSet<String>>>,
    restored_at: Arc<RwLock<HashMap<String, u64>>>,
}

impl HttpFlowTool {
    pub fn new() -> Self {
        // Dedicated client for this tool. We deliberately do NOT use reqwest's
        // built-in cookie_store: it would share cookies across every named
        // session. Instead, each named session gets its own jar below and we
        // attach the `cookie` header manually so sessions stay isolated.
        let client = reqwest::Client::builder()
            // Ambient proxy env must not launder hunt traffic through
            // an unnamed first hop the scope gate never saw; the
            // scope-checked destination is the connection.
            .no_proxy()
            .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
            .connect_timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|error| {
                crate::logging::warn(&format!(
                    "httpflow client setup failed: {error}; retrying without optional settings"
                ));
                // Review-28: do not panic if even the minimal client fails
                // to build. `Client::new()` is the last-resort fallback; log
                // loudly because its default redirect policy differs from
                // the `Policy::none()` this tool requires, so callers can
                // see the degraded setup instead of the process dying here.
                crate::logging::warn(
                    "httpflow: minimal client build also failed; retrying with only \
                     no-proxy + no-redirect (never Client::new(): its defaults would \
                     honour ambient proxy env and follow redirects out of scope)",
                );
                loop {
                    match reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                    {
                        Ok(client) => break client,
                        Err(error) => {
                            crate::logging::warn(&format!(
                                "httpflow: minimal client build failed: {error}; retrying"
                            ));
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                    }
                }
            });

        Self {
            client,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            observations: Arc::new(RwLock::new(HashMap::new())),
            domain_cookies: Arc::new(RwLock::new(HashMap::new())),
            auth_headers: Arc::new(RwLock::new(HashMap::new())),
            loaded_owners: Arc::new(RwLock::new(std::collections::HashSet::new())),
            dirty_owners: Arc::new(RwLock::new(std::collections::HashSet::new())),
            restored_at: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

#[derive(Clone, Deserialize)]
struct HttpFlowInput {
    // `action` is optional on purpose: models frequently call httpflow with
    // just `{"url": "..."}`. Defaulting to `request` lets those calls succeed
    // instead of failing with "missing field `action`".
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    actor_a: Option<String>,
    #[serde(default)]
    actor_b: Option<String>,
    #[serde(default)]
    missing_url: Option<String>,
    #[serde(default)]
    marker: Option<String>,
    preview_comparison: Option<PreviewComparison>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: Option<HashMap<String, String>>,
    /// `set_auth`: read the credential from this file instead of
    /// transcribing it through tool-call text.
    #[serde(default)]
    auth_token_file: Option<String>,
    /// `set_auth`: the credential value, when it is short or already at
    /// hand. Prefer `auth_token_file` for long tokens.
    #[serde(default)]
    auth_token: Option<String>,
    /// `import_cookies`: cookies captured outside httpflow (typically
    /// exported from the browser) as name/value pairs, used to seed
    /// this session. Bound to the origin of `url`.
    #[serde(default)]
    import_cookies: Option<Vec<ImportedCookie>>,
    /// `import_cookies`: the same cookies as one raw `Cookie` header
    /// value ("a=1; b=2"), when the capture is in that shape.
    #[serde(default)]
    cookie_header: Option<String>,
    /// `set_auth`: header to carry the credential (default Authorization).
    #[serde(default)]
    auth_header_name: Option<String>,
    /// `set_auth`: scheme prefix for the header value (default "Bearer";
    /// pass an empty string to store the raw token).
    #[serde(default)]
    auth_scheme: Option<String>,
    #[serde(default)]
    body: Option<String>,
    /// `graphql`: query document; sent as POST JSON
    /// {query, variables, operationName} with browser-parity headers.
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    variables: Option<serde_json::Value>,
    #[serde(default)]
    operation_name: Option<String>,
    /// Multipart form parts (fields + file parts). When present the
    /// body is encoded as `multipart/form-data` with a generated
    /// boundary; mutually exclusive with `body`.
    #[serde(default)]
    multipart: Option<Vec<MultipartPart>>,
    /// `race`: how many identical concurrent requests to fire
    /// (2..=32, default 10).
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    race_count: Option<u64>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    follow_redirects: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    extract_csrf: Option<bool>,
    #[serde(default)]
    csrf_selector: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
    /// `max_body_chars`: how many characters of the response body to
    /// display (default 8192). Larger only on an explicit request —
    /// the hunt path never needs a full 100 KB page to decide the next
    /// probe, and full-body dumps were ~120k characters of context in
    /// the measured run.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    max_body_chars: Option<u64>,
    /// `allow_challenge`: skip the bot-protection heuristic entirely. The
    /// response is returned either way — detection is advisory — but this
    /// keeps a known-good endpoint from carrying a challenge hint.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    allow_challenge: Option<bool>,
    /// `raw`: emit the response body untouched (no `<style>`/`<script>`
    /// stripping, no XSSI rewrite) for byte-level work. Still bounded by
    /// `max_body_chars`. It does not suppress the challenge annotation;
    /// `allow_challenge` does that.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    raw: Option<bool>,
    /// `show_cookies`: include full cookie values. Off by default — the jar
    /// view reports name, length and a value hash, which is what a refresh
    /// actually needs.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    include_values: Option<bool>,
    /// `show_cookies`: return only cookies whose name matches this string.
    #[serde(default)]
    cookie_name: Option<String>,
    /// `show_cookies`: a cheap endpoint that returns the signed-in account as
    /// JSON (for example `/api/me`). Called once per session and cached, so
    /// "which identity is this session?" is answerable instead of inferred —
    /// the inference is what produced the false "both sessions are the same
    /// user" conclusion. Never send a credential to it; the session's own
    /// cookies are used.
    #[serde(default)]
    identity_url: Option<String>,
    /// `import_cookies`: the cookie `Domain` attribute from the capture
    /// (for example `.example.com`). When given, the imported cookies attach
    /// to every host that the domain covers — the operator's capture said
    /// `Domain=.infomaniak.com` and the previous version nonetheless bound it
    /// to one origin, silently dropping it on every sibling subdomain.
    #[serde(default)]
    cookie_domain: Option<String>,
    /// Oracle metadata (see the `oracle-fuzzing` reference): the
    /// known-bad baseline signature — what failure looks like
    /// (status / size / error string) — recorded before mutating.
    /// Echoed back in race output so the anomaly call is auditable
    /// against the baseline that was declared up front, not one
    /// reconstructed after the fact. Metadata only; never sent.
    #[serde(default)]
    oracle_baseline: Option<String>,
    /// Oracle metadata: what distinguishes an anomaly from the
    /// baseline (e.g. "status", "size", "words", "regex:<pattern>",
    /// "timing"). Echoed with `oracle_baseline`; never sent.
    #[serde(default)]
    oracle_discriminator: Option<String>,
}

impl HttpFlowInput {
    /// The declared oracle as an output object, or `None` when the
    /// caller declared neither half — absent metadata stays absent
    /// from the output rather than appearing as nulls. A half-
    /// declared oracle echoes with the missing half as null, so
    /// the gap is visible instead of silently completed.
    fn oracle_metadata(&self, request_count: usize) -> Option<Value> {
        if self.oracle_baseline.is_none() && self.oracle_discriminator.is_none() {
            return None;
        }
        Some(json!({
            "baseline": self.oracle_baseline,
            "discriminator": self.oracle_discriminator,
            "request_count": request_count,
        }))
    }
}

/// A stable, non-reversible fingerprint of a cookie value: the first 8 hex
/// characters of its SHA-256. Lets a refresh say "this cookie changed" without
/// putting the secret in the transcript.
fn value_fingerprint(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(value.as_bytes());
    hex::encode(&digest[..4])
}

/// Redact a Set-Cookie value while preserving every attribute:
/// `sid=<redacted sha256:1a2b3c4d>; Path=/; Secure; HttpOnly; SameSite=Lax`.
/// Cookie-flag findings need the attributes; the session value itself
/// must not land in transcript or context.
fn redact_set_cookie(value: &str) -> String {
    let mut parts = value.split(';');
    let Some(first) = parts.next() else {
        return String::new();
    };
    let (name, cookie_value) = match first.split_once('=') {
        Some((name, cookie_value)) => (name.trim(), cookie_value.trim()),
        None => (first.trim(), ""),
    };
    let mut out = format!(
        "{name}=<redacted sha256:{}>",
        value_fingerprint(cookie_value)
    );
    for attribute in parts {
        let attribute = attribute.trim();
        if !attribute.is_empty() {
            out.push_str("; ");
            out.push_str(attribute);
        }
    }
    out
}

/// Ordered `name: value` lines for display/evidence, duplicates
/// preserved, bounded so a header flood cannot swamp the transcript.
/// Truncation is announced, never silent. Test-only wrapper: the
/// request path feeds [`HeaderLineAccumulator`] directly.
#[cfg(test)]
fn format_response_header_lines(pairs: impl Iterator<Item = (String, String)>) -> Vec<String> {
    let mut accumulator = HeaderLineAccumulator::default();
    for (name, value) in pairs {
        accumulator.push(&name, &value);
    }
    accumulator.finish()
}

/// Incremental header-line formatter, so the request path builds
/// the header map and the display lines in one pass over the
/// response headers instead of stringifying every header twice.
#[derive(Default)]
struct HeaderLineAccumulator {
    lines: Vec<String>,
    bytes: usize,
    omitted: usize,
}

impl HeaderLineAccumulator {
    fn push(&mut self, name: &str, value: &str) {
        const MAX_HEADERS: usize = 100;
        const MAX_BYTES: usize = 16 * 1024;
        let redacted;
        let value = if name.eq_ignore_ascii_case("set-cookie") {
            redacted = redact_set_cookie(value);
            redacted.as_str()
        } else {
            value
        };
        let line = format!("{}: {}", name.to_ascii_lowercase(), value);
        if self.lines.len() >= MAX_HEADERS || self.bytes + line.len() > MAX_BYTES {
            self.omitted += 1;
            return;
        }
        self.bytes += line.len();
        self.lines.push(line);
    }

    fn finish(mut self) -> Vec<String> {
        if self.omitted > 0 {
            self.lines.push(format!(
                "[{} further response headers omitted by display bound]",
                self.omitted
            ));
        }
        self.lines
    }
}

/// Pull a short, quotable account identifier out of a JSON identity response.
///
/// Prefers the fields that identify an *account* (`id`, `sub`, `login`,
/// `email`, `account`, `username`, `user`) over anything else, and truncates
/// the result so a full profile body never reaches the transcript. Returns
/// `None` when the payload carries nothing account-shaped, so the caller can
/// say "this endpoint does not identify an account" instead of caching a
/// number that happens to be the first field in the object.
fn extract_identity_hint(body: &str) -> Option<String> {
    const MAX_IDENTITY_CHARS: usize = 120;
    const PREFERRED: &[&str] = &[
        "id",
        "sub",
        "uuid",
        "login",
        "email",
        "account",
        "account_id",
        "username",
        "user",
        "user_id",
        "name",
    ];
    let value: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    // Look one level deep: identity endpoints commonly wrap the account
    // (`{"data": {...}}`, `{"user": {...}}`), and the wrapper key is itself a
    // useful hint (`user 1234`).
    let mut scopes: Vec<(&str, &serde_json::Map<String, serde_json::Value>)> = Vec::new();
    if let Some(root) = value.as_object() {
        scopes.push(("", root));
        for key in [
            "data",
            "user",
            "account",
            "me",
            "profile",
            "result",
            "current_user",
        ] {
            if let Some(inner) = root.get(key).and_then(|inner| inner.as_object()) {
                scopes.push((key, inner));
            }
        }
    }
    for (prefix, scope) in scopes {
        for key in PREFERRED {
            let Some(field) = scope.get(*key) else {
                continue;
            };
            let rendered = match field {
                serde_json::Value::String(text) => text.trim().to_string(),
                serde_json::Value::Number(number) => number.to_string(),
                _ => continue,
            };
            if rendered.is_empty() {
                continue;
            }
            let label = if prefix.is_empty() {
                (*key).to_string()
            } else {
                format!("{prefix}.{key}")
            };
            let rendered: String = rendered.chars().take(MAX_IDENTITY_CHARS).collect();
            return Some(format!("{label}={rendered}"));
        }
    }
    None
}

/// One `multipart/form-data` part: a plain field (`value`), or a
/// file part (`filename` + `value` or `content_base64`, optional
/// `content_type`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct MultipartPart {
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
}

const MAX_MULTIPART_PARTS: usize = 64;
const MAX_MULTIPART_BYTES: usize = 10 * 1024 * 1024;
/// Race batch bounds: enough concurrency to win a double-spend
/// window, small enough that one call cannot flood a target.
pub(crate) const MIN_RACE_COUNT: u64 = 2;
pub(crate) const MAX_RACE_COUNT: u64 = 32;

fn validate_multipart_token(kind: &str, value: &str) -> Result<()> {
    anyhow::ensure!(
        !value.is_empty()
            && !value
                .chars()
                .any(|c| matches!(c, '\r' | '\n' | '"') || c.is_control()),
        "multipart {kind} {value:?} is not encodable (no quotes, CR/LF, or controls)"
    );
    Ok(())
}

/// Encode parts as a `multipart/form-data` body for `boundary`.
/// Pure and byte-exact: the same parts and boundary always produce
/// the same bytes, which is what makes race batches identical and
/// upload probes reproducible. Shared with the raw `http` tool.
pub(crate) fn encode_multipart(parts: &[MultipartPart], boundary: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    anyhow::ensure!(
        !parts.is_empty() && parts.len() <= MAX_MULTIPART_PARTS,
        "multipart requires 1..={MAX_MULTIPART_PARTS} parts"
    );
    validate_multipart_token("boundary", boundary)?;
    let mut body: Vec<u8> = Vec::new();
    for part in parts {
        validate_multipart_token("field name", &part.name)?;
        let content: Vec<u8> = match (&part.content_base64, &part.value) {
            (Some(encoded), _) => {
                anyhow::ensure!(
                    encoded.len() <= MAX_MULTIPART_BYTES.div_ceil(3) * 4,
                    "multipart part {:?} exceeds the {MAX_MULTIPART_BYTES}-byte limit",
                    part.name
                );
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| {
                        anyhow::anyhow!("multipart part {:?}: bad base64: {err}", part.name)
                    })?
            }
            (None, Some(value)) => {
                anyhow::ensure!(
                    value.len() <= MAX_MULTIPART_BYTES,
                    "multipart part {:?} exceeds the {MAX_MULTIPART_BYTES}-byte limit",
                    part.name
                );
                value.as_bytes().to_vec()
            }
            (None, None) => Vec::new(),
        };
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match &part.filename {
            Some(filename) => {
                validate_multipart_token("filename", filename)?;
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        part.name, filename
                    )
                    .as_bytes(),
                );
                let content_type = part
                    .content_type
                    .as_deref()
                    .unwrap_or("application/octet-stream");
                anyhow::ensure!(
                    !content_type.chars().any(|c| matches!(c, '\r' | '\n')),
                    "multipart content_type is not encodable"
                );
                body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
            }
            None => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{}\"\r\n", part.name)
                        .as_bytes(),
                );
                if let Some(content_type) = &part.content_type {
                    anyhow::ensure!(
                        !content_type.chars().any(|c| matches!(c, '\r' | '\n')),
                        "multipart content_type is not encodable"
                    );
                    body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
                }
            }
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&content);
        body.extend_from_slice(b"\r\n");
        anyhow::ensure!(
            body.len() <= MAX_MULTIPART_BYTES,
            "multipart body exceeds {MAX_MULTIPART_BYTES} bytes"
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(body)
}

/// A boundary that does not occur in the encoded content. Seeded
/// from time+pid; extended until absent from the body bytes.
pub(crate) fn multipart_boundary(parts: &[MultipartPart]) -> Result<(String, Vec<u8>)> {
    use sha2::{Digest, Sha256};
    let seed = format!(
        "{}:{}:{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        parts.iter().map(|part| &part.name).collect::<Vec<_>>()
    );
    let mut boundary = format!(
        "----alphacode{}",
        hex::encode(&Sha256::digest(seed.as_bytes())[..16])
    );
    loop {
        let body = encode_multipart(parts, &boundary)?;
        // The delimiters themselves contain the boundary; check the
        // content cannot forge one by searching for a mid-body
        // delimiter beyond the expected part count.
        let delimiter = format!("--{boundary}");
        let occurrences = body
            .windows(delimiter.len())
            .filter(|window| *window == delimiter.as_bytes())
            .count();
        if occurrences == parts.len() + 1 {
            return Ok((boundary, body));
        }
        boundary.push('x');
    }
}

#[derive(Clone, Deserialize)]
struct ImportedCookie {
    name: String,
    value: String,
}

#[derive(Clone, Deserialize)]
struct PreviewComparison {
    public: ContentSample,
    tested: ContentSample,
    entitled: Option<ContentSample>,
}

#[derive(Clone, Deserialize)]
struct ContentSample {
    object_id: String,
    text: String,
}

fn compare_preview(samples: &PreviewComparison) -> Result<ToolOutput> {
    let public = &samples.public;
    let tested = &samples.tested;
    let entitled = samples.entitled.as_ref();
    anyhow::ensure!(
        !public.object_id.trim().is_empty()
            && public.object_id == tested.object_id
            && entitled.is_none_or(|sample| sample.object_id == public.object_id),
        "compare_preview requires the same nonempty object ID in every capture"
    );
    let verdict = if tested.text == public.text {
        "same_as_public_preview"
    } else if entitled.is_some_and(|sample| sample.text == tested.text)
        && !tested.text.trim().is_empty()
    {
        "matches_entitled_control"
    } else {
        "inconclusive_difference"
    };
    Ok(ToolOutput::new(
        json!({
            "comparison": verdict,
            "public_characters": public.text.chars().count(),
            "tested_characters": tested.text.chars().count(),
            "entitled_characters": entitled.map(|sample| sample.text.chars().count()),
            "interpretation": "Exact comparison of supplied content fields. Verify the captures, actor entitlements and the specific protected bytes before reporting."
        })
        .to_string(),
    ))
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    /// Ordered terminal-response header lines, duplicates preserved,
    /// Set-Cookie values fingerprinted (attributes intact). The map
    /// above collapses duplicates and cannot evidence cookie flags,
    /// CSP, CORS, or repeated headers.
    #[serde(default)]
    header_lines: Vec<String>,
    body: String,
    url: String,
    redirect_chain: Vec<String>,
    cookies: Vec<String>,
}

#[async_trait]
impl Tool for HttpFlowTool {
    fn name(&self) -> &str {
        "httpflow"
    }

    fn description(&self) -> &str {
        "Stateful HTTP for authenticated workflows: sessions isolate cookies, import browser \
         cookies, extract CSRF values, normalise XSSI JSON, and follow redirects correctly. Supports \
         `multipart` uploads, action=race with `race_count` for concurrency tests, compare_actors \
         for two-actor authorization diffs, and `oracle_baseline`/`oracle_discriminator` anomaly \
         checks. `raw:true` returns the unstripped body. `allow_challenge:true` skips the advisory \
         bot check; responses are still returned. Error statuses retain their bodies; oversized \
         bodies return capped partials. Partial results are returned with a truncation notice so \
         absence past the cap is unknown. `graphql` sends JSON POST with browser-like headers. When \
         browser and HTTP results differ, compare cookies and User-Agent. Named sessions (cookies, domain cookies, stored auth, cached identity) persist per agent session in an owner-only file and are restored on restart; clear_session deletes them, and restored state is announced in show_cookies — re-verify identity before authz conclusions."
    }

    fn parameters_schema(&self) -> Value {
        let content_sample = json!({
            "type": "object",
            "properties": {
                "object_id": {"type":"string"},
                "text": {"type":"string", "description":"Complete decoded protected field from the captured response. Exclude metadata, omitted content, and summaries."}
            },
            "required": ["object_id", "text"]
        });
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["request", "graphql", "race", "compare_actors", "compare_preview", "get_csrf", "clear_session", "show_cookies", "set_auth", "import_cookies"],
                    "description": "request sends HTTP; race sends 2..=32 identical concurrent requests and returns each result. compare_actors diffs cookie sessions with a missing-object control; compare_preview diffs captures offline. get_csrf extracts tokens; session, auth and cookie state are managed by the session actions. show_cookies takes identity_url to name the signed-in account."
                },
                "identity_url": {"type": "string", "description": "show_cookies: a cheap JSON endpoint that names the signed-in account (e.g. https://host/api/me). Called once per session with the session's own cookies and cached, so 'is this the same user?' is measured instead of inferred. Reported as session_identity."},
                "cookie_domain": {"type": "string", "description": "import_cookies: the capture's cookie Domain attribute (e.g. .example.com). The imported cookies then attach to every host that domain covers instead of only the origin of url. Pass it when the browser capture carried Domain= and the engagement spans sibling subdomains."},
                "import_cookies": {
                    "type": "array",
                    "description": "import_cookies: cookies captured outside httpflow (e.g. exported from the browser after an interactive login) as name/value pairs. They are stored in the session's jar for the origin of url — the same scoping as cookies the tool captures itself — and are never echoed back.",
                    "items": {
                        "type": "object",
                        "required": ["name", "value"],
                        "properties": {"name": {"type": "string"}, "value": {"type": "string"}}
                    }
                },
                "cookie_header": {"type": "string", "description": "import_cookies: the same cookies as one raw Cookie header value (\"a=1; b=2\"), when the capture is in that shape. Either import_cookies or cookie_header (or both) must be given."},
                "auth_token_file": {"type":"string", "description":"set_auth: path to a file containing the credential. Preferred over auth_token: the value is read byte-exact and never transcribed."},
                "auth_token": {"type":"string", "description":"set_auth: the credential value directly (short tokens only)."},
                "auth_header_name": {"type":"string", "description":"set_auth: header carrying the credential (default: Authorization)."},
                "auth_scheme": {"type":"string", "description":"set_auth: scheme prefix for the header value (default: Bearer; empty string stores the raw token)."},
                "session": {
                    "type": "string",
                    "description": "Session name for cookie persistence (default: 'default')."
                },
                "url": {
                    "type": "string",
                    "description": "Target URL. Required for request and get_csrf."
                },
                "query": {"type":"string","description":"graphql: query document. Sent POST JSON {query, variables, operationName}."},
                "variables": {"type":"object","description":"graphql: variables object."},
                "operation_name": {"type":"string","description":"graphql: operationName."},
                "actor_a": {"type":"string", "description":"compare_actors: established session label for the test actor."},
                "actor_b": {"type":"string", "description":"compare_actors: distinct established session label for the resource owner."},
                "missing_url": {"type":"string", "description":"compare_actors: explicitly authorized missing-object control on the same origin."},
                "marker": {"type":"string", "description":"compare_actors: optional owned fixture marker to check in each response."},
                "preview_comparison": {
                    "type": "object",
                    "description": "compare_preview: complete same-object content captures from the public baseline, the tested actor and optionally an entitled control. No HTTP requests are sent.",
                    "properties": {"public": content_sample, "tested": content_sample, "entitled": content_sample},
                    "required": ["public", "tested"]
                },
                "method": {
                    "type": "string",
                    "enum": ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"],
                    "description": "HTTP method (default: GET)."
                },
                "allow_duplicate_mutation": {
                    "type": "boolean",
                    "description": "Set true for a deliberate repeat of an identical mutating request (POST/PUT/PATCH/DELETE) already fired in this engagement; without it the repeat still runs but is annotated with the prior receipt. Consumed by the registry, never sent."
                },
                "headers": {
                    "type": "object",
                    "description": "Custom HTTP headers.",
                    "additionalProperties": { "type": "string" }
                },
                "body": {
                    "type": "string",
                    "maxLength": MAX_REQUEST_BODY_BYTES,
                    "description": "Request body (for POST/PUT/PATCH), limited to 10 MiB. Race bodies are limited to 1 MiB because they are copied to each concurrent request. Mutually exclusive with multipart."
                },
                "multipart": {
                    "type": "array",
                    "description": "Multipart form parts for uploads: fields {name, value} and file parts {name, filename, content_type, value|content_base64}. Encoded as multipart/form-data with a generated boundary. Request bodies are limited to 10 MiB; race bodies are limited to 1 MiB because they are copied to each concurrent request.",
                    "items": {
                        "type": "object",
                        "required": ["name"],
                        "properties": {
                            "name": {"type": "string"},
                            "value": {"type": "string", "description": "Field value, or file content as text."},
                            "filename": {"type": "string", "description": "Present = file part with this filename."},
                            "content_type": {"type": "string", "description": "File part content type (default application/octet-stream)."},
                            "content_base64": {"type": "string", "description": "File content as base64; wins over value."}
                        }
                    }
                },
                "race_count": {
                    "type": "integer",
                    "minimum": 2,
                    "maximum": 32,
                    "description": "race: identical concurrent requests to fire (default 10). The batch is scope-checked once and explicitly exempt from per-host pacing; redirects are not followed."
                },
                "oracle_baseline": {
                    "type": "string",
                    "description": "Oracle metadata, never sent: the known-bad baseline signature recorded before mutating (what failure looks like — status, size, error string). Declare it up front; race output echoes it as oracle.baseline with the request count so anomaly calls stay auditable."
                },
                "oracle_discriminator": {
                    "type": "string",
                    "description": "Oracle metadata, never sent: what distinguishes an anomaly from the baseline — status, size, words, regex:<pattern>, or timing. Echoed as oracle.discriminator in race output."
                },
                "follow_redirects": {
                    "type": "boolean",
                    "description": "Follow 3xx redirects with correct method switching (default: true). POST→303/301/302 becomes GET."
                },
                "extract_csrf": {
                    "type": "boolean",
                    "description": "Extract CSRF token from response HTML and include in output."
                },
                "csrf_selector": {
                    "type": "string",
                    "description": "CSS selector for CSRF token input (default: 'input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]')."
                },
                "timeout": {
                    "type": "integer",
                    "description": "Total timeout in seconds across the whole redirect chain (default: 60, max: 120)."
                },
                "max_body_chars": {
                    "type": "integer",
                    "description": "Response body characters to display (default: 8192). Bodies past the cap are truncated with an explicit notice (absence past the cap is unknown, not a negative); <style>/<script> blocks are stripped with an excerpt annotation. Request more only for a named byte range you actually need."
                },
                "raw": {
                    "type": "boolean",
                    "description": "Emit the response body untouched: no <script>/<style> stripping, no XSSI rewrite (still bounded by max_body_chars). Required for reflected-XSS checks — a marker reflected inside a script block is stripped from the default display — and for byte-level work on minified bundles or exact-body proof. raw does not suppress the challenge_suspected annotation; use allow_challenge:true to skip that check."
                },
                "allow_challenge": {
                    "type": "boolean",
                    "description": "Skip the bot-protection heuristic annotation. The response is returned either way; detection is advisory."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Be maximally tolerant of what providers send:
        // - stringified JSON (`"{\"action\": ...}"`, double-encoded)
        // - single-element array wrapping the object
        // - bare URL string
        // - null / empty (model called with no args)
        // All of these previously surfaced as
        // "arguments must be a JSON object, got ..." which models could not
        // recover from. Normalize first, then give a *specific* error.
        let input = normalize_httpflow_input(input);
        let mut params: HttpFlowInput = serde_json::from_value(input).map_err(|err| {
            anyhow::anyhow!(
                "httpflow arguments not understood ({err}). Send an object like \
                 {{\"action\": \"request\", \"url\": \"https://...\", \
                 \"method\": \"GET\"}}. `action` is one of \
                 request, race, compare_actors, compare_preview, get_csrf, clear_session, show_cookies, set_auth, import_cookies (defaults to \
                 `request` when `url` is given)."
            )
        })?;
        // Default: a bare `{"url": "..."}` means `request`.
        let action = params
            .action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if params.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                    "request"
                } else {
                    ""
                }
            });
        if action.is_empty() {
            return Err(anyhow::anyhow!(
                "httpflow needs `action` (or `url`). Send an object like \
                 {{\"action\": \"request\", \"url\": \"https://...\", \"method\": \"GET\"}}. \
                 Valid actions: request, graphql, race, compare_actors, compare_preview, get_csrf, clear_session, show_cookies, set_auth, import_cookies."
            ));
        }
        let session_name = params.session.as_deref().unwrap_or("default");
        // Restore this owner's hunt identities once per process
        // (restart survival). compare_preview is offline and must not
        // touch credential state at all.
        if action != "compare_preview" {
            self.ensure_identities_loaded(&ctx.session_id).await;
        }
        let outcome = match action {
            "request" => self.send_request(&params, session_name, &ctx).await,
            "graphql" => {
                // GraphQL convenience: correct POST JSON shape +
                // content-type, so a 404 means the endpoint/route —
                // not a missing header class. Browser session cookies
                // still need import_cookies or browser action=fetch.
                let query = params.query.clone().ok_or_else(|| {
                    anyhow::anyhow!(
                        "graphql requires `query`, e.g. {{\"action\":\"graphql\",\"url\":\"https://host/graphql\",\"query\":\"{{ me {{ id }} }}\"}}"
                    )
                })?;
                let mut payload = serde_json::json!({"query": query});
                if let Some(variables) = &params.variables {
                    payload["variables"] = variables.clone();
                }
                if let Some(name) = &params.operation_name {
                    payload["operationName"] = serde_json::json!(name);
                }
                params.method = Some("POST".to_string());
                params.body = Some(payload.to_string());
                params
                    .headers
                    .get_or_insert_with(Default::default)
                    .entry("content-type".to_string())
                    .or_insert_with(|| "application/json".to_string());
                self.send_request(&params, session_name, &ctx).await
            }
            "race" => self.race(&params, session_name, &ctx).await,
            "compare_actors" => self.compare_actors(&params, &ctx).await,
            "compare_preview" => compare_preview(params.preview_comparison.as_ref().context(
                "compare_preview requires preview_comparison with public and tested captures",
            )?),
            "get_csrf" => {
                self.get_csrf_token(&params, session_name, &ctx.session_id)
                    .await
            }
            "clear_session" => self.clear_session(session_name, &ctx.session_id).await,
            "show_cookies" => self.show_cookies(&params, session_name, &ctx).await,
            "set_auth" => self.set_auth(&params, session_name, &ctx.session_id).await,
            "import_cookies" => self.import_cookies(&params, session_name, &ctx).await,
            _ => Err(anyhow::anyhow!(
                "Unknown action: {}. Use request, graphql, race, compare_actors, compare_preview, get_csrf, clear_session, show_cookies, set_auth, or import_cookies.",
                action
            )),
        };
        // Persist identity changes even when the action failed after
        // rotating a cookie: the jar already changed, and losing the
        // rotation on restart is the identity-drift bug.
        self.persist_identities_if_dirty(&ctx.session_id).await;
        outcome
    }
}

fn normalize_httpflow_input(input: Value) -> Value {
    match &input {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Value::Object(serde_json::Map::new());
            }
            // Bare URL sent as a raw string.
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && !trimmed.contains(char::is_whitespace)
                && trimmed.len() < 4096
            {
                let mut map = serde_json::Map::new();
                map.insert("url".to_string(), Value::String(trimmed.to_string()));
                return Value::Object(map);
            }
            // Try up to 3 levels of stringified JSON (double-encoded).
            let mut current = trimmed.to_string();
            for _ in 0..3 {
                if current.is_empty() {
                    break;
                }
                match serde_json::from_str::<Value>(&current) {
                    Ok(Value::Object(_)) => {
                        return serde_json::from_str(&current)
                            .unwrap_or(Value::Object(serde_json::Map::new()));
                    }
                    Ok(Value::String(inner)) => {
                        current = inner;
                        continue;
                    }
                    Ok(Value::Array(arr)) if arr.len() == 1 => {
                        // Guarded by `arr.len() == 1`; `unwrap_or` keeps this
                        // panic-free even if the guard ever changes.
                        return normalize_httpflow_input(
                            arr.into_iter().next().unwrap_or(Value::Null),
                        );
                    }
                    Ok(_) => break,
                    Err(_) => break,
                }
            }
            Value::Object(serde_json::Map::new())
        }
        Value::Array(arr) if arr.len() == 1 => {
            normalize_httpflow_input(arr.first().cloned().unwrap_or(Value::Null))
        }
        Value::Object(_) => input,
        // Null, number, bool, empty array: let serde report the specific
        // missing field instead of a generic type error.
        _ => Value::Object(serde_json::Map::new()),
    }
}

impl HttpFlowTool {
    async fn compare_actors(
        &self,
        params: &HttpFlowInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        use sha2::{Digest, Sha256};
        let actor_a = params
            .actor_a
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires actor_a"))?;
        let actor_b = params
            .actor_b
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires actor_b"))?;
        anyhow::ensure!(
            actor_a != actor_b,
            "compare_actors requires distinct actor session labels"
        );
        anyhow::ensure!(
            params
                .method
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case("GET"))
                && params.body.is_none()
                && params.headers.is_none(),
            "compare_actors accepts only GET without custom headers or a body; establish each actor session separately"
        );
        anyhow::ensure!(
            params
                .marker
                .as_ref()
                .is_none_or(|m| !m.is_empty() && m.len() <= 256),
            "marker must contain 1–256 bytes"
        );
        let target = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires url"))?;
        let missing = params
            .missing_url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires missing_url"))?;
        let target_url = Url::parse(target)?;
        let missing_url = Url::parse(missing)?;
        anyhow::ensure!(
            matches!(target_url.scheme(), "http" | "https")
                && target_url.host_str().is_some()
                && target_url.username().is_empty()
                && target_url.password().is_none()
                && target_url.fragment().is_none()
                && missing_url.username().is_empty()
                && missing_url.password().is_none()
                && missing_url.fragment().is_none()
                && target_url.origin() == missing_url.origin()
                && target_url != missing_url,
            "url and missing_url must be distinct HTTP(S) URLs on the same origin without credentials or fragments"
        );
        for url in [target, missing] {
            super::scope::enforce_call(ctx, self.name(), &json!({"url":url}))
                .map_err(anyhow::Error::msg)?;
        }
        let origin = target_url.origin().ascii_serialization();
        let sessions = self.sessions.read().await;
        let key = |actor: &str| (ctx.session_id.clone(), actor.to_string(), origin.clone());
        let a = sessions.get(&key(actor_a)).cloned().ok_or_else(|| {
            anyhow::anyhow!("actor_a has no established cookie session for this origin")
        })?;
        let b = sessions.get(&key(actor_b)).cloned().ok_or_else(|| {
            anyhow::anyhow!("actor_b has no established cookie session for this origin")
        })?;
        drop(sessions);
        let a_cookies = a.read().await.clone();
        let b_cookies = b.read().await.clone();
        anyhow::ensure!(
            !a_cookies.is_empty() && !b_cookies.is_empty() && a_cookies != b_cookies,
            "actor cookie jars must be nonempty and distinct; session validity and ownership still require independent verification"
        );

        let rate = super::scope::session_scope_policy(&ctx.session_id)
            .map(|p| p.max_rate_rps)
            .filter(|r| *r > 0)
            .unwrap_or(1)
            .min(10);
        let pacing = std::time::Duration::from_secs_f64(1.0 / f64::from(rate));
        let mut rows = Vec::new();
        let mut rate_limited = false;
        for (index, (role, actor, url)) in [
            ("test_actor", actor_a, target),
            ("owner_control", actor_b, target),
            ("missing_control", actor_a, missing),
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                tokio::time::sleep(pacing).await;
            }
            let mut request = params.clone();
            request.url = Some(url.to_string());
            request.method = Some("GET".to_string());
            request.follow_redirects = Some(false);
            request.extract_csrf = Some(false);
            // Read the whole body for the differential. The default display
            // cap (8 KB) is what the agent sees, but the oracle is a *marker
            // search*: a canary past 8 KB used to read as "absent" whenever
            // the request was the sole writer of the display cap, and a
            // stripped `<script>` broke byte-level reasoning. `raw` keeps the
            // bytes untouched; the cap matches the transport's own limit, so
            // every read that is possible is also compared.
            request.raw = Some(true);
            request.max_body_chars = Some(super::httpflow::MAX_RESPONSE_SIZE as u64);
            let output = self
                .send_request(&request, actor, ctx)
                .await
                .map_err(|error| anyhow::anyhow!("compare_actors stopped at {role}: {error}"))?;
            let status: u16 = output
                .output
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("compare_actors could not parse {role} response"))?;
            let body = output
                .output
                .split_once("\n\n")
                .map(|(_, body)| body)
                .unwrap_or("");
            // Absence is only evidence over the *whole* body. If the
            // displayed body was cut — by the display cap, by the
            // transport's own size limit, or by any other truncation —
            // "not found" is unknown, never `false`. Reporting `false`
            // here is how a marker past the cap becomes a false negative
            // in a differential the agent then treats as a control.
            let truncated =
                body.contains("\n\n[truncated, ") || body.contains("...\n\n[truncated, ");
            let marker_present = params.marker.as_ref().map(|marker| {
                if body.contains(marker) {
                    Some(true)
                } else if truncated {
                    None
                } else {
                    Some(false)
                }
            });
            rows.push(json!({"role":role,"session":actor,"url":url,"status":status,"sample_bytes":body.len(),"sample_sha256":hex::encode(Sha256::digest(body.as_bytes())),"body_truncated":truncated,"marker_present":marker_present}));
            if status == 429 {
                rate_limited = true;
                break;
            }
        }
        Ok(ToolOutput::new(serde_json::to_string(
            &json!({"complete":rows.len() == 3 && !rate_limited,"rate_limited":rate_limited,"observations":rows,"interpretation":"Signals only: confirm session validity, owned fixtures, intended policy, response semantics and independent reproduction before claiming a vulnerability. Redirects were not followed. Bodies were read raw and untruncated up to the transport's 5 MB limit, so a null marker_present means the body was cut and absence is unknown, not confirmed."}),
        )?))
    }

    /// Fire `race_count` identical requests concurrently — the race
    /// primitive business-logic testing needs and serialized
    /// mutating calls cannot express (audit P8). One scope check for
    /// the batch, one session snapshot (cookies + stored auth +
    /// headers + body bytes identical for every request), a barrier
    /// release so the requests actually overlap, and per-response
    /// status/body/timing so a double-spend is visible in the
    /// result. The batch is explicitly exempt from per-host pacing
    /// — pacing would serialize exactly what is being tested — and
    /// the exemption is logged and named in the output. Redirects
    /// are not followed: a 3xx is a response, not a hop.
    async fn race(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("race requires `url`"))?;
        let count = params.race_count.unwrap_or(10);
        anyhow::ensure!(
            (MIN_RACE_COUNT..=MAX_RACE_COUNT).contains(&count),
            "race_count must be {MIN_RACE_COUNT}..={MAX_RACE_COUNT}, got {count}"
        );
        let count = count as usize;
        let method = params.method.as_deref().unwrap_or("GET").to_uppercase();
        anyhow::ensure!(
            matches!(
                method.as_str(),
                "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS"
            ),
            "race method must be a standard HTTP method, got {method:?}"
        );
        // Scope-checked once per target for the whole batch.
        super::scope::enforce_call(ctx, self.name(), &json!({"url": url}))
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            params.body.is_none() || params.multipart.is_none(),
            "send either `body` or `multipart`, not both"
        );
        if let Some(body) = params.body.as_deref() {
            anyhow::ensure!(
                body.len() <= MAX_RACE_REQUEST_BODY_BYTES,
                "race request bodies are limited to {} bytes because the body is copied to each concurrent request",
                MAX_RACE_REQUEST_BODY_BYTES
            );
        }
        let (body, content_type): (Option<Vec<u8>>, Option<String>) = match &params.multipart {
            Some(parts) => {
                let (boundary, encoded) = multipart_boundary(parts)?;
                anyhow::ensure!(
                    encoded.len() <= MAX_RACE_REQUEST_BODY_BYTES,
                    "race multipart bodies are limited to {} bytes because the body is copied to each concurrent request",
                    MAX_RACE_REQUEST_BODY_BYTES
                );
                (
                    Some(encoded),
                    Some(format!("multipart/form-data; boundary={boundary}")),
                )
            }
            None => (params.body.clone().map(String::into_bytes), None),
        };

        // One session snapshot for every request in the batch.
        let parsed = Url::parse(url)?;
        let origin = parsed.origin().ascii_serialization();
        let jar = self
            .get_session_cookies(&ctx.session_id, session_name, url)
            .await?;
        let cookies_snapshot = jar.read().await.clone();
        let explicit_cookie = params.headers.as_ref().is_some_and(|headers| {
            headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("cookie"))
        });
        anyhow::ensure!(
            !explicit_cookie || cookies_snapshot.is_empty(),
            "This session already has stored cookies for the URL. Remove the explicit Cookie header or use a new session."
        );
        let stored_auth = {
            let auth = self.auth_headers.read().await;
            auth.get(&(ctx.session_id.clone(), session_name.to_string(), origin))
                .cloned()
        };
        let timeout_secs = match params.timeout {
            Some(0) | None => 60,
            Some(n) => n.min(120),
        };

        crate::alphacode_logging::warn(&format!(
            "httpflow race: {count} concurrent identical requests, per-host pacing explicitly exempted for this batch (session={} url={url})",
            ctx.session_id
        ));

        let barrier = Arc::new(tokio::sync::Barrier::new(count));
        let mut handles = Vec::with_capacity(count);
        for index in 0..count {
            let client = self.client.clone();
            let barrier = Arc::clone(&barrier);
            let url = url.to_string();
            let method = method.clone();
            let headers = params.headers.clone();
            let cookies = cookies_snapshot.clone();
            let stored_auth = stored_auth.clone();
            let body = body.clone();
            let content_type = content_type.clone();
            handles.push(tokio::spawn(async move {
                let mut builder = match method.as_str() {
                    "POST" => client.post(&url),
                    "PUT" => client.put(&url),
                    "DELETE" => client.delete(&url),
                    "PATCH" => client.patch(&url),
                    "HEAD" => client.head(&url),
                    "OPTIONS" => client.request(reqwest::Method::OPTIONS, &url),
                    _ => client.get(&url),
                }
                .timeout(std::time::Duration::from_secs(timeout_secs));
                if !cookies.is_empty() && !explicit_cookie {
                    let cookie_header: Vec<String> =
                        cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    builder = builder.header("cookie", cookie_header.join("; "));
                }
                if let Some(headers) = &headers {
                    for (key, value) in headers {
                        builder = builder.header(key.as_str(), value.as_str());
                    }
                }
                if let Some((name, value)) = &stored_auth {
                    let overridden = headers.as_ref().is_some_and(|headers| {
                        headers.keys().any(|key| key.eq_ignore_ascii_case(name))
                    });
                    if !overridden {
                        builder = builder.header(name.as_str(), value.as_str());
                    }
                }
                if let Some(body) = &body
                    && !body.is_empty()
                {
                    if let Some(content_type) = &content_type {
                        builder = builder.header("content-type", content_type.as_str());
                    }
                    builder = builder.body(body.clone());
                }
                // Barrier release: every request leaves together.
                barrier.wait().await;
                let started = std::time::Instant::now();
                match builder.send().await {
                    Ok(mut response) => {
                        let status = response.status().as_u16();
                        let (set_cookies, cookie_warning) =
                            Self::parse_cookies_from_headers(response.headers());
                        // Bounded per-response capture: a race result
                        // needs the discriminating bytes, not 32 full
                        // bodies in memory and context.
                        const MAX_RACE_BODY_BYTES: usize = 64 * 1024;
                        let mut captured: Vec<u8> = Vec::new();
                        let mut truncated = false;
                        loop {
                            match response.chunk().await {
                                Ok(Some(chunk)) => {
                                    if captured.len() + chunk.len() > MAX_RACE_BODY_BYTES {
                                        let keep = MAX_RACE_BODY_BYTES - captured.len();
                                        captured.extend_from_slice(&chunk[..keep]);
                                        truncated = true;
                                        break;
                                    }
                                    captured.extend_from_slice(&chunk);
                                }
                                Ok(None) => break,
                                Err(error) => {
                                    return (
                                        index,
                                        json!({"index":index,"status":status,"elapsed_ms":started.elapsed().as_millis(),"error":format!("body read failed: {error}"),"cookie_warning":cookie_warning}),
                                        set_cookies,
                                    );
                                }
                            }
                        }
                        let text = String::from_utf8_lossy(&captured);
                        let display: String = text.chars().take(2048).collect();
                        let mut response = json!({
                            "index": index,
                            "status": status,
                            "elapsed_ms": started.elapsed().as_millis(),
                            "body": display,
                            "body_truncated": truncated || text.chars().count() > 2048,
                        });
                        if let Some(warning) = cookie_warning {
                            response["cookie_warning"] = json!(warning);
                        }
                        (
                            index,
                            response,
                            set_cookies,
                        )
                    }
                    Err(error) => (
                        index,
                        json!({"index":index,"status":null,"elapsed_ms":started.elapsed().as_millis(),"error":error.to_string()}),
                        HashMap::new(),
                    ),
                }
            }));
        }
        let mut responses: Vec<Value> = Vec::with_capacity(count);
        let mut merged_cookies: HashMap<String, String> = HashMap::new();
        let mut cookie_warnings = Vec::new();
        for handle in handles {
            match handle.await {
                Ok((_, response, set_cookies)) => {
                    if let Some(warning) = response["cookie_warning"].as_str() {
                        cookie_warnings.push(warning.to_string());
                    }
                    merged_cookies.extend(set_cookies);
                    responses.push(response);
                }
                Err(error) => responses
                    .push(json!({"status":null,"error":format!("race task failed: {error}")})),
            }
        }
        responses.sort_by_key(|response| response["index"].as_u64().unwrap_or(u64::MAX));
        if !merged_cookies.is_empty() {
            self.mark_identities_dirty(&ctx.session_id).await;
            let mut jar_guard = jar.write().await;
            let (names, rotated, warning) =
                Self::merge_response_cookies(&mut jar_guard, &merged_cookies);
            if let Some(warning) = warning {
                cookie_warnings.push(warning);
            }
            drop(jar_guard);
            // A race is exactly where rotation matters: several concurrent
            // responses each issuing the session cookie is how a superseded
            // login shows up, and the observation has to come from the same
            // place as an ordinary request's.
            let origin = Url::parse(url)?.origin().ascii_serialization();
            // A race's responses are all recorded as 200 above, so a
            // transition can never fire from this call; the credential flag is
            // still recorded truthfully so a *later* same-session request is
            // judged against a credentialed baseline rather than an assumed
            // one. `cookies_snapshot` is the jar as it stood when these
            // requests went out (taken before the race), and `stored_auth` the
            // stored header — either one means the batch carried a credential.
            let credentialed = !cookies_snapshot.is_empty() || stored_auth.is_some();
            self.record_observation(
                &ctx.session_id,
                session_name,
                &origin,
                200,
                &names,
                &rotated,
                credentialed,
            )
            .await;
        }
        if !cookie_warnings.is_empty() {
            responses.push(json!({"cookie_warnings": cookie_warnings}));
        }
        let mut status_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for response in &responses {
            let key = response["status"]
                .as_u64()
                .map(|status| status.to_string())
                .unwrap_or_else(|| "error".to_string());
            *status_counts.entry(key).or_default() += 1;
        }
        let mut output = json!({
            "action": "race",
            "url": url,
            "method": method,
            "count": count,
            "pacing_exemption": "per-host pacing explicitly exempted for this bounded, scope-checked batch; the exemption is logged",
            "status_counts": status_counts,
            "responses": responses,
            "interpretation": "Per-response evidence only: a race finding needs the state change read back from the application (balance, redemption count, object state), not merely multiple 2xx responses.",
        });
        // Echo the declared oracle only when one was declared;
        // absent metadata leaves the output byte-identical.
        if let Some(oracle) = params.oracle_metadata(count)
            && let Some(object) = output.as_object_mut()
        {
            object.insert("oracle".to_string(), oracle);
        }
        Ok(ToolOutput::new(serde_json::to_string(&output)?))
    }

    async fn get_session_cookies(
        &self,
        owner: &str,
        session_name: &str,
        url: &str,
    ) -> Result<CookieJar> {
        let parsed = Url::parse(url)?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none(),
            "httpflow requires an HTTP(S) URL without embedded credentials"
        );
        let origin = parsed.origin().ascii_serialization();
        let key = (owner.to_string(), session_name.to_string(), origin);
        // Read-lock fast path: every redirect hop resolves its jar here,
        // and the jar almost always already exists. Only a first-seen
        // (owner, session, origin) takes the write lock (re-checked
        // under it, so concurrent first hops still share one jar).
        if let Some(jar) = self.sessions.read().await.get(&key) {
            return Ok(Arc::clone(jar));
        }
        let mut sessions = self.sessions.write().await;
        anyhow::ensure!(
            sessions.contains_key(&key) || sessions.len() < MAX_HTTPFLOW_SESSION_ORIGINS,
            "httpflow has reached its limit of {MAX_HTTPFLOW_SESSION_ORIGINS} active session/origin jars. Use clear_session for an unused session before creating another."
        );
        Ok(sessions
            .entry(key)
            .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
            .clone())
    }

    /// Record what one response did to the session, and report a session
    /// transition when the status dropped from 2xx to 401/403 **on a request
    /// that actually carried a credential**.
    ///
    /// Two signals come out of one place because they are the same question —
    /// "is this response an authorization answer, or a session event?".
    /// A 401/403 that follows a 2xx on the same session is far more often an
    /// expired, replaced or superseded cookie than a fresh denial: the previous
    /// request proved the request *was* authorized. Reporting it as
    /// `expired_or_superseded` is what stops that being read as a permission
    /// result — in the measured session it produced the conclusion "both
    /// sessions are the same user", which then cost four turns and a false
    /// report.
    ///
    /// `credentialed` is the guard that keeps that reasoning sound. The
    /// inference needs the previous 2xx to have been *authorized by a
    /// credential*; if the session held no cookie and no stored auth header,
    /// the earlier 2xx was simply a public or unauthenticated response, and a
    /// later 401/403 is an ordinary access decision about the object, not a
    /// session transition. Observed live: an unauthenticated host returned 200
    /// on a public path and 403 on a private one, and this function reported
    /// `expired_or_superseded` — which would have invalidated a perfectly good
    /// authorization control. A diagnosis that can be asserted without any
    /// credential is a false positive generator.
    #[allow(clippy::too_many_arguments)]
    async fn record_observation(
        &self,
        owner: &str,
        session_name: &str,
        origin: &str,
        status: u16,
        set_cookie_names: &[String],
        rotated: &[String],
        credentialed: bool,
    ) -> Option<String> {
        let key = (
            owner.to_string(),
            session_name.to_string(),
            origin.to_string(),
        );
        let mut observations = self.observations.write().await;
        let entry = observations.entry(key).or_default();
        let previous = entry.previous_status;
        let previous_credentialed = entry.previous_was_credentialed;
        entry.previous_status = Some(status);
        entry.previous_was_credentialed = credentialed;
        entry.last_set_cookie_names = set_cookie_names.to_vec();
        entry.last_rotated_names = rotated.to_vec();
        // A transition needs the earlier request to have been credentialed:
        // without that, the 2xx proved nothing about a session and a later
        // 401/403 is a plain access decision, not a session event.
        let transitioned = credentialed
            && previous_credentialed
            && matches!(previous, Some(prev) if (200..300).contains(&prev))
            && matches!(status, 401 | 403);
        if transitioned {
            // The session demonstrably answered for itself moments ago, so an
            // authorization denial now means the credential changed. The
            // identity cache belongs to the old credential: drop it rather
            // than report a stale account.
            entry.identity = None;
            entry.identity_source = None;
            return Some(format!(
                "session_state: expired_or_superseded — this session returned {previous:?} on \
                 {origin} earlier and now returns {status}. The previous request proved the \
                 session was authenticated, so treat this as the credential having been \
                 replaced or expired (or a second login superseding it), not as an access \
                 decision about the object. Re-check the session's identity before comparing \
                 it with another session."
            ));
        }
        None
    }

    /// Split `Set-Cookie` headers into names, and the subset whose value
    /// replaced one already present (a genuine rotation rather than a re-send
    /// of the same value).
    fn rotate_set_cookie_names(
        prior: &HashMap<String, String>,
        values: &HashMap<String, String>,
    ) -> (Vec<String>, Vec<String>) {
        let mut names: Vec<String> = values.keys().cloned().collect();
        names.sort();
        let mut rotated: Vec<String> = names
            .iter()
            .filter(|name| prior.get(*name).is_some_and(|old| old != &values[*name]))
            .cloned()
            .collect();
        rotated.sort();
        (names, rotated)
    }

    fn parse_cookies_from_headers(
        headers: &reqwest::header::HeaderMap,
    ) -> (HashMap<String, String>, Option<String>) {
        let mut cookies = HashMap::new();
        let mut skipped = 0usize;
        for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
            if let Ok(cookie_str) = value.to_str() {
                // Parse "name=value; ..." format
                if let Some(pair) = cookie_str.split(';').next()
                    && let Some((name, value)) = pair.split_once('=')
                {
                    let name = name.trim();
                    let value = value.trim();
                    if validate_response_cookie(name, value).is_err() {
                        skipped += 1;
                        continue;
                    }
                    if !cookies.contains_key(name) && cookies.len() >= MAX_SESSION_COOKIES {
                        skipped += 1;
                        continue;
                    }
                    cookies.insert(name.to_string(), value.to_string());
                }
            } else {
                skipped += 1;
            }
        }
        let warning = (skipped > 0).then(|| {
            format!(
                "Skipped {skipped} response cookie(s) with unsupported values or beyond the per-response limit"
            )
        });
        (cookies, warning)
    }

    fn merge_response_cookies(
        jar: &mut HashMap<String, String>,
        incoming: &HashMap<String, String>,
    ) -> (Vec<String>, Vec<String>, Option<String>) {
        let (names, rotated) = Self::rotate_set_cookie_names(jar, incoming);
        let mut skipped = 0usize;
        for (name, value) in incoming {
            if !jar.contains_key(name) && jar.len() >= MAX_SESSION_COOKIES {
                skipped += 1;
                continue;
            }
            jar.insert(name.clone(), value.clone());
        }
        let warning = (skipped > 0).then(|| {
            format!(
                "Skipped {skipped} new response cookie(s) because the session jar is at its {MAX_SESSION_COOKIES}-cookie limit"
            )
        });
        (names, rotated, warning)
    }

    async fn send_request(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("URL is required"))?;

        let method = params.method.as_deref().unwrap_or("GET").to_uppercase();
        let follow = params.follow_redirects.unwrap_or(true);
        let initial_origin = Url::parse(url)?.origin();
        let explicit_cookie_headers = params
            .headers
            .iter()
            .flat_map(|headers| headers.keys())
            .filter(|name| name.eq_ignore_ascii_case("cookie"))
            .count();
        anyhow::ensure!(
            explicit_cookie_headers <= 1,
            "Supply a single Cookie header. Header names are case-insensitive."
        );

        let mut redirect_chain = Vec::new();
        let mut current_url = url.to_string();
        let mut current_method = method.clone();
        // Body as bytes with an explicit content type when the caller
        // built one (multipart). `body` and `multipart` together are
        // refused rather than silently preferring one.
        anyhow::ensure!(
            params.body.is_none() || params.multipart.is_none(),
            "send either `body` or `multipart`, not both"
        );
        if let Some(body) = params.body.as_deref() {
            anyhow::ensure!(
                body.len() <= MAX_REQUEST_BODY_BYTES,
                "request bodies are limited to {MAX_REQUEST_BODY_BYTES} bytes"
            );
        }
        let (mut current_body, mut current_content_type): (Option<Vec<u8>>, Option<String>) =
            match &params.multipart {
                Some(parts) => {
                    anyhow::ensure!(
                        !matches!(current_method.as_str(), "GET" | "HEAD"),
                        "multipart requires a body-carrying method (POST/PUT/PATCH)"
                    );
                    let (boundary, encoded) = multipart_boundary(parts)?;
                    (
                        Some(encoded),
                        Some(format!("multipart/form-data; boundary={boundary}")),
                    )
                }
                None => (params.body.clone().map(String::into_bytes), None),
            };
        let mut all_cookies: Vec<String> = Vec::new();
        // One total deadline for the whole chain (see
        // request_timeout_budget): each hop gets only what is left.
        let budget = request_timeout_budget(params.timeout);
        let deadline = std::time::Instant::now() + budget;

        for hop in 0..MAX_REDIRECTS {
            // Build request
            let parsed_url =
                Url::parse(&current_url).context(format!("Invalid URL: {}", current_url))?;
            let cookies = self
                .get_session_cookies(&ctx.session_id, session_name, &current_url)
                .await?;

            let mut request_builder = match current_method.as_str() {
                "GET" => self.client.get(&current_url),
                "POST" => self.client.post(&current_url),
                "PUT" => self.client.put(&current_url),
                "DELETE" => self.client.delete(&current_url),
                "PATCH" => self.client.patch(&current_url),
                "HEAD" => self.client.head(&current_url),
                "OPTIONS" => self.client.request(reqwest::Method::OPTIONS, &current_url),
                _ => self.client.get(&current_url),
            };

            // This hop's share of the total chain budget. Exhaustion is
            // reported as the chain timeout it is, with the chain so
            // far, not as a fresh per-hop transport failure.
            let hop_budget =
                remaining_budget(deadline, std::time::Instant::now()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "httpflow total timeout of {budget:?} exceeded across the redirect \
                         chain at hop {hop} ({current_url}); chain so far: {}",
                        if redirect_chain.is_empty() {
                            "<none>".to_string()
                        } else {
                            redirect_chain.join(" -> ")
                        }
                    )
                })?;
            request_builder = request_builder.timeout(hop_budget);

            let same_origin = parsed_url.origin() == initial_origin;
            // Did this hop actually carry a credential? Only a credentialed
            // request can prove "the session was authenticated" moments before
            // a 401/403, which is the premise of the `expired_or_superseded`
            // diagnosis. Without this, a public 200 followed by a 403 on a
            // private object was reported as a session transition.
            let mut hop_credentialed = false;
            if same_origin && explicit_cookie_headers == 1 {
                if hop == 0 {
                    anyhow::ensure!(
                        cookies.read().await.is_empty(),
                        "This session already has stored cookies for the URL. Remove the explicit Cookie header or use a new session."
                    );
                }
                hop_credentialed = true;
            } else {
                let mut pairs: Vec<String> = {
                    let jar = cookies.read().await;
                    jar.iter().map(|(k, v)| format!("{}={}", k, v)).collect()
                };
                // Cookies imported with an explicit `Domain` attribute attach
                // by host coverage, not by the origin the capture happened to
                // use. Without this, an operator's `.example.com` capture was
                // stored against one origin and silently absent on every
                // sibling subdomain, which reads as "the session is not
                // authenticated there" — the wrong conclusion about a working
                // credential.
                if let Some(host) = parsed_url.host_str() {
                    let store = self.domain_cookies.read().await;
                    if let Some(imported) =
                        store.get(&(ctx.session_id.clone(), session_name.to_string()))
                    {
                        for cookie in imported.iter().filter(|c| c.matches_host(host)) {
                            pairs.push(format!("{}={}", cookie.name, cookie.value));
                        }
                    }
                }
                if !pairs.is_empty() {
                    hop_credentialed = true;
                    request_builder = request_builder.header("cookie", pairs.join("; "));
                }
            }

            // Add custom headers
            if let Some(headers) = &params.headers
                && same_origin
            {
                for (key, value) in headers {
                    request_builder = request_builder.header(key.as_str(), value.as_str());
                }
            }

            // Browser-parity defaults: fetch() from a page sends
            // Accept/Accept-Language/Sec-Fetch-* (and Origin on POST);
            // their absence is a classic WAF 404/403 trigger that reads
            // as "endpoint missing". Caller headers always win.
            {
                let has = |name: &str| {
                    params.headers.as_ref().is_some_and(|headers| {
                        headers.keys().any(|key| key.eq_ignore_ascii_case(name))
                    })
                };
                if !has("accept") {
                    request_builder = request_builder.header("accept", "*/*");
                }
                if !has("accept-language") {
                    request_builder = request_builder.header("accept-language", "en-US,en;q=0.9");
                }
                if same_origin {
                    if !has("sec-fetch-dest") {
                        request_builder = request_builder.header("sec-fetch-dest", "empty");
                    }
                    if !has("sec-fetch-mode") {
                        request_builder = request_builder.header("sec-fetch-mode", "cors");
                    }
                    if !has("sec-fetch-site") {
                        request_builder = request_builder.header("sec-fetch-site", "same-origin");
                    }
                    if current_method == "POST" && !has("origin") {
                        request_builder =
                            request_builder.header("origin", initial_origin.ascii_serialization());
                    }
                }
            }

            // Attach the session's stored auth header (set via
            // `set_auth`) when the caller did not set that header
            // explicitly on this request. Same-origin only, like the
            // cookie jar: a stored credential must never leak to a
            // redirect target on another origin.
            if same_origin {
                let stored = {
                    let auth = self.auth_headers.read().await;
                    auth.get(&(
                        ctx.session_id.clone(),
                        session_name.to_string(),
                        initial_origin.ascii_serialization(),
                    ))
                    .cloned()
                };
                if let Some((name, value)) = stored {
                    let overridden = params.headers.as_ref().is_some_and(|headers| {
                        headers.keys().any(|key| key.eq_ignore_ascii_case(&name))
                    });
                    if !overridden {
                        hop_credentialed = true;
                        request_builder = request_builder.header(name.as_str(), value.as_str());
                    }
                }
            }

            // Add body for POST/PUT/PATCH. An explicit content type
            // (multipart boundary, or a caller-supplied header) wins;
            // sniffing only fills the gap, and never duplicates a
            // caller Content-Type.
            if let Some(ref body) = current_body
                && !body.is_empty()
            {
                let caller_content_type = params.headers.as_ref().is_some_and(|headers| {
                    headers
                        .keys()
                        .any(|name| name.eq_ignore_ascii_case("content-type"))
                });
                if !caller_content_type {
                    let sniffed = {
                        let text = String::from_utf8_lossy(body);
                        let trimmed = text.trim_start();
                        if trimmed.starts_with('{') || trimmed.starts_with('[') {
                            "application/json"
                        } else {
                            "application/x-www-form-urlencoded"
                        }
                    };
                    let content_type = current_content_type.as_deref().unwrap_or(sniffed);
                    request_builder = request_builder.header("content-type", content_type);
                }
                request_builder = request_builder.body(body.clone());
            }

            // Set referer
            let send_budget =
                remaining_budget(deadline, std::time::Instant::now()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "httpflow total timeout of {budget:?} exceeded across the redirect \
                         chain at hop {hop} ({current_url})"
                    )
                })?;
            let response = tokio::time::timeout(send_budget, request_builder.send())
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "httpflow total timeout of {budget:?} exceeded across the redirect \
                         chain at hop {hop} ({current_url})"
                    )
                })?
                .context(format!("Request to {} failed", current_url))?;

            let status = status_from_response(&response);
            let response_url = response.url().to_string();
            // One pass: header map (duplicates collapse, last wins)
            // and ordered display lines (duplicates preserved) from
            // the same stringified pairs.
            let mut response_headers: HashMap<String, String> = HashMap::new();
            let mut header_line_accumulator = HeaderLineAccumulator::default();
            for (name, value) in response.headers().iter() {
                let name = name.to_string();
                let value = value.to_str().unwrap_or("").to_string();
                header_line_accumulator.push(&name, &value);
                response_headers.insert(name, value);
            }
            let header_lines = header_line_accumulator.finish();

            // Store cookies from response
            let (new_cookies, cookie_warning) =
                Self::parse_cookies_from_headers(response.headers());
            let set_cookie_names_this_hop = if new_cookies.is_empty() {
                // No Set-Cookie this hop: nothing to merge, so no jar
                // write lock (the common case on redirect chains).
                (Vec::new(), Vec::new())
            } else {
                self.mark_identities_dirty(&ctx.session_id).await;
                let mut jar = cookies.write().await;
                // Names and rotations are computed against the jar *before* the
                // merge: afterwards every incoming name looks unchanged because
                // it was just written.
                let (names, rotated) = Self::rotate_set_cookie_names(&jar, &new_cookies);
                anyhow::ensure!(
                    jar.len()
                        + new_cookies
                            .keys()
                            .filter(|name| !jar.contains_key(*name))
                            .count()
                        <= MAX_SESSION_COOKIES,
                    "response would exceed the session cookie limit ({MAX_SESSION_COOKIES})"
                );
                for (k, v) in &new_cookies {
                    jar.insert(k.clone(), v.clone());
                    all_cookies.push(k.clone());
                }
                (names, rotated)
            };

            // Read response body, still inside the chain budget: a
            // slow-drip body must not outlive the total timeout.
            let body_budget =
                remaining_budget(deadline, std::time::Instant::now()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "httpflow total timeout of {budget:?} exceeded across the redirect \
                         chain at hop {hop} ({current_url})"
                    )
                })?;
            let body = tokio::time::timeout(body_budget, read_response_body(response))
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "httpflow total timeout of {budget:?} exceeded reading the body \
                         at hop {hop} ({current_url})"
                    )
                })??;

            // Challenge detection is ADVISORY, never fatal.
            //
            // This used to be `return Err(...)`, discarding a fully read
            // response because a heuristic fired. Observed cost in one live
            // session: four genuine 200s thrown away — a JSON
            // `{"result":"success"}` profile endpoint, an org-list API, an SPA
            // shell, and an ngrok interstitial — each forcing a fallback to
            // `bash curl` that lost the session jar and the exchange record.
            // A detection heuristic must never be able to delete the
            // evidence it is judging. The body, status and headers are
            // returned as-is and the suspicion is attached as a typed field
            // the caller can weigh (or ignore, with `allow_challenge`).
            let challenge = if params.allow_challenge.unwrap_or(false) {
                None
            } else {
                Self::detect_bot_protection(status, &body, &response_headers).then(|| {
                    json!({
                        "reason": "response matches a bot-protection challenge profile",
                        "body_bytes": body.len(),
                        "content_type": response_headers
                            .get("content-type")
                            .cloned()
                            .unwrap_or_default(),
                    })
                })
            };

            // Handle redirects
            if follow && is_redirect(status) {
                let location = response_headers
                    .get("location")
                    .or_else(|| response_headers.get("Location"));

                if let Some(location) = location {
                    // Resolve relative URL
                    let base = Url::parse(&current_url)?;
                    let redirect_url = base
                        .join(location)
                        .context(format!("Invalid redirect URL: {}", location))?
                        .to_string();

                    redirect_chain.push(current_url.clone());

                    // A redirect is the cheapest way for an allowed request to
                    // leave the engagement, so every hop is re-checked against
                    // the session scope before it is followed. This loop had no
                    // validation at all before: not scope, and not even the
                    // SSRF guard `webfetch` applies.
                    if let Err(reason) = crate::alphacode_app_core::tool::scope::check_redirect(
                        ctx.session_id.as_str(),
                        "httpflow",
                        url,
                        &redirect_url,
                    ) {
                        return Err(anyhow::anyhow!("{reason}"));
                    }

                    // POST → 303 always becomes GET
                    // POST → 301/302 becomes GET (browser convention)
                    // Other redirects preserve method
                    current_method = if matches!(status, 301..=303) && current_method == "POST" {
                        current_body = None; // GET has no body
                        current_content_type = None;
                        "GET".to_string()
                    } else {
                        current_method
                    };

                    current_url = redirect_url;
                    continue;
                }
            }

            // Terminal response
            let csrf_token = if params.extract_csrf.unwrap_or(false) {
                self.extract_csrf_token(&body, params.csrf_selector.as_deref())
            } else {
                None
            };

            // Move, don't clone: this is the terminal response, so
            // the body/headers have no later owner. Display below
            // borrows `result.body`.
            let result = HttpResponse {
                status,
                headers: response_headers,
                header_lines,
                body,
                url: response_url,
                redirect_chain,
                cookies: all_cookies,
            };

            // Session bookkeeping for this exchange: which cookies the response
            // issued, which of those actually replaced an older value, and
            // whether the status just fell from 2xx to 401/403 (a session
            // transition, not an access decision).
            let (issued_names, issued_rotated) = &set_cookie_names_this_hop;
            let observation_origin = initial_origin.ascii_serialization();
            let session_state = self
                .record_observation(
                    &ctx.session_id,
                    session_name,
                    &observation_origin,
                    status,
                    issued_names,
                    issued_rotated,
                    hop_credentialed,
                )
                .await;

            let mut output = format!(
                "HTTP {} {}\nURL: {}\n",
                result.status,
                status_text(result.status),
                result.url
            );

            if let Some(warning) = cookie_warning {
                output.push_str(&format!("Cookie warning: {warning}\n"));
            }

            if !issued_rotated.is_empty() {
                // Rotation is the signal that matters: a re-sent cookie keeps
                // the same value and means nothing changed, while a changed
                // value means the session was re-issued — often because a
                // second login superseded the first.
                output.push_str(&format!(
                    "cookies_rotated: {} (a stored value was replaced by this response)\n",
                    issued_rotated.join(", ")
                ));
            }
            if let Some(session_state) = &session_state {
                output.push_str(&format!("\n{session_state}\n"));
            }

            if !result.redirect_chain.is_empty() {
                output.push_str(&format!(
                    "Redirect chain: {}\n",
                    result.redirect_chain.join(" → ")
                ));
            }

            // Full ordered header block: headers are a proof channel
            // (cookie flags, CSP, CORS, x-*-proof), and the old
            // allowlist dropped exactly the headers findings cite.
            // Set-Cookie values arrive fingerprinted; attributes intact.
            if !result.header_lines.is_empty() {
                output.push_str("Response headers:\n");
                for line in &result.header_lines {
                    output.push_str(&format!("{line}\n"));
                }
            }

            if !result.cookies.is_empty() {
                output.push_str(&format!(
                    "Cookie names set: {}\n",
                    result.cookies.join(", ")
                ));
            }

            if let Some(token) = csrf_token {
                output.push_str(&format!("\nCSRF token: {}\n", token));
            }
            if let Some(challenge) = &challenge {
                // Advisory, actionable, and explicitly non-blocking. The
                // response above is the real one either way.
                output.push_str(&format!(
                    "\nchallenge_suspected: {} (body_bytes: {}). The response was \
                     returned unmodified — judge it on its content. Pass \
                     allow_challenge:true to skip this check (raw:true only \
                     un-strips the body display; it does not suppress this \
                     annotation).\n",
                    challenge["reason"].as_str().unwrap_or("heuristic match"),
                    challenge["body_bytes"].as_u64().unwrap_or(0),
                ));
            }
            if matches!(result.status, 401 | 403 | 429 | 503) {
                // cf-ray rides on every Cloudflare response; only
                // cf-mitigated: challenge marks an actual mitigation.
                let provider_mitigation = result.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("cf-mitigated")
                        && value.trim().eq_ignore_ascii_case("challenge")
                });
                output.push_str(&format!(
                    "\naccess_control_observation: HTTP {} returned. This may be an application authorization decision or an edge/WAF control; status alone does not prove which. {}WAF baseline before classifying: send ONE benign request to the same path/method with a harmless value in the same parameter. Benign also blocked (same status/rule id) = edge/WAF or auth wall, probe inconclusive; benign passes and only the payload blocks = the control works for that class, record any WAF rule id from the body/headers as evidence. Treat it as a working control only when the response matches the expected secure behavior; otherwise record the probe as inconclusive. Do not repeat blocked probes without a new, authorized reason.\n",
                    result.status,
                    if provider_mitigation {
                        "Cloudflare mitigation headers were present. "
                    } else {
                        "No provider-specific mitigation header was detected. "
                    }
                ));
            }

            // XSSI framing breaks JSON parsers and used to push
            // agents into hand-stripping it inside browser eval.
            // Display the normalised payload and say so; the raw
            // body is exactly the noted prefix followed by what is
            // shown, so the normalisation hides nothing.
            let (display_body, xssi_prefix_len) = match strip_xssi_prefix(&result.body) {
                Some(stripped) => (stripped, result.body.len() - stripped.len()),
                None => (result.body.as_str(), 0),
            };
            if xssi_prefix_len > 0 {
                output.push_str(&format!(
                    "XSSI prefix stripped: the raw body began with a {xssi_prefix_len}-byte \
                     XSSI anti-script prefix; the raw body is that prefix followed by \
                     the body below.\n"
                ));
            }

            // Output hygiene (AlphaBench post-mortem P1): full HTML
            // bodies dumped ~120k characters of context in the
            // measured run. <style>/<script> blocks are stripped
            // before display, and the default display cap is 8 KB —
            // larger only on an explicit max_body_chars request.
            //
            // `raw:true` bypasses all of it for byte-level work (minified
            // bundles, signature checks, exact-header proof): the body is
            // emitted exactly as received, still bounded by the caller's cap.
            if params.raw.unwrap_or(false) {
                let max_body_chars = params
                    .max_body_chars
                    .map(|n| usize::try_from(n).unwrap_or(DEFAULT_DISPLAY_BODY_CHARS))
                    .unwrap_or(DEFAULT_DISPLAY_BODY_CHARS);
                // Untouched bytes, still bounded: `raw` means "do not rewrite
                // the body", not "ignore the caller's size limit".
                output.push_str(&format!(
                    "\n{}",
                    truncate_body(&result.body, max_body_chars)
                ));
                return Ok(ToolOutput::new(output));
            }
            let display_body = strip_style_script(display_body);
            let max_body_chars = params
                .max_body_chars
                .map(|n| usize::try_from(n).unwrap_or(DEFAULT_DISPLAY_BODY_CHARS))
                .unwrap_or(DEFAULT_DISPLAY_BODY_CHARS);
            output.push_str(&format!(
                "\n{}",
                truncate_body(&display_body, max_body_chars)
            ));

            return Ok(ToolOutput::new(output));
        }

        Err(anyhow::anyhow!(
            "Too many redirects ({}). Last URL: {}",
            MAX_REDIRECTS,
            current_url
        ))
    }

    async fn get_csrf_token(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        owner: &str,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("URL is required"))?;

        // First fetch the page
        let cookies = self.get_session_cookies(owner, session_name, url).await?;
        let mut request_builder = self.client.get(url);
        let timeout_secs = match params.timeout {
            Some(0) | None => 60,
            Some(n) => n.min(120),
        };
        request_builder = request_builder.timeout(std::time::Duration::from_secs(timeout_secs));
        if let Some(headers) = &params.headers {
            for (key, value) in headers {
                request_builder = request_builder.header(key.as_str(), value.as_str());
            }
        }

        // Attach cookies from jar
        {
            let jar = cookies.read().await;
            if !jar.is_empty() {
                let cookie_header: Vec<String> =
                    jar.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
                request_builder = request_builder.header("cookie", cookie_header.join("; "));
            }
        }

        let response = request_builder
            .send()
            .await
            .context(format!("Failed to fetch {}", url))?;
        if response.status().is_redirection() {
            return Err(anyhow::anyhow!(
                "CSRF page redirected; use the request action to follow only permitted redirects before extracting a token"
            ));
        }

        // Store cookies
        let (new_cookies, cookie_warning) = Self::parse_cookies_from_headers(response.headers());
        if !new_cookies.is_empty() {
            self.mark_identities_dirty(owner).await;
        }
        {
            let mut jar = cookies.write().await;
            anyhow::ensure!(
                jar.len()
                    + new_cookies
                        .keys()
                        .filter(|name| !jar.contains_key(*name))
                        .count()
                    <= MAX_SESSION_COOKIES,
                "response would exceed the session cookie limit ({MAX_SESSION_COOKIES})"
            );
            for (k, v) in &new_cookies {
                jar.insert(k.clone(), v.clone());
            }
        }

        let body = read_response_body(response).await?;

        // Extract CSRF token
        let selector = params.csrf_selector.as_deref().unwrap_or(
            "input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]",
        );

        match self.extract_csrf_token(&body, Some(selector)) {
            Some(token) => Ok(ToolOutput::new(format!(
                "CSRF token extracted: {}\n\nSelector: {}{}",
                token,
                selector,
                cookie_warning.map_or_else(String::new, |warning| format!(
                    "\nCookie warning: {warning}"
                ))
            ))),
            None => Ok(ToolOutput::new(format!(
                "No CSRF token found.\nSelector tried: {}\n\nTip: Inspect the page HTML and provide a custom csrf_selector.{}",
                selector,
                cookie_warning.map_or_else(String::new, |warning| format!(
                    "\nCookie warning: {warning}"
                ))
            ))),
        }
    }

    fn extract_csrf_token(&self, html: &str, selector: Option<&str>) -> Option<String> {
        let document = Html::parse_document(html);
        let selector_str = selector.unwrap_or(
            "input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]",
        );

        if let Ok(sel) = Selector::parse(selector_str) {
            for el in document.select(&sel) {
                if let Some(value) = el.value().attr("value") {
                    return Some(value.to_string());
                }
            }
        }

        // Fallback: look for meta tags
        if let Ok(sel) = Selector::parse("meta[name=csrf-token], meta[name=_csrf]") {
            for el in document.select(&sel) {
                if let Some(content) = el.value().attr("content") {
                    return Some(content.to_string());
                }
            }
        }

        None
    }

    /// Store an auth credential on the session, bound to the origin of
    /// `url`. The value comes from `auth_token_file` when given (the
    /// model writes the token to a file once, byte-exact, and never
    /// transcribes it again) or from `auth_token` directly. The stored
    /// value is never echoed back; the confirmation reports only the
    /// header name and value length.
    async fn set_auth(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        owner: &str,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .context("set_auth requires `url` (its origin binds the credential)")?;
        let parsed = Url::parse(url).context(format!("Invalid URL: {url}"))?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
            "set_auth requires an HTTP(S) URL"
        );
        let origin = parsed.origin().ascii_serialization();

        let token = if let Some(file) = params.auth_token_file.as_deref() {
            use std::io::Read as _;
            let handle = std::fs::File::open(file)
                .with_context(|| format!("reading auth token file {file}"))?;
            let mut raw = String::new();
            handle
                .take(MAX_AUTH_TOKEN_BYTES as u64 + 1)
                .read_to_string(&mut raw)
                .with_context(|| format!("reading auth token file {file}"))?;
            anyhow::ensure!(
                raw.len() <= MAX_AUTH_TOKEN_BYTES,
                "auth token file exceeds the {MAX_AUTH_TOKEN_BYTES}-byte limit"
            );
            raw.trim().to_string()
        } else if let Some(token) = params.auth_token.as_deref() {
            anyhow::ensure!(
                token.len() <= MAX_AUTH_TOKEN_BYTES,
                "auth credential is limited to {MAX_AUTH_TOKEN_BYTES} bytes"
            );
            token.trim().to_string()
        } else {
            anyhow::bail!("set_auth requires `auth_token_file` (preferred) or `auth_token`");
        };
        anyhow::ensure!(!token.is_empty(), "the auth credential is empty");
        anyhow::ensure!(
            !token.contains(char::is_whitespace),
            "the auth credential contains whitespace; it was probably truncated or \
             wrapped in transit — re-capture it to a file and retry"
        );

        let header_name = params
            .auth_header_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("Authorization")
            .to_string();
        let scheme = params.auth_scheme.as_deref().unwrap_or("Bearer").trim();
        let value = if scheme.is_empty() {
            token
        } else {
            format!("{scheme} {token}")
        };
        let value_len = value.len();
        anyhow::ensure!(
            value_len <= MAX_AUTH_TOKEN_BYTES,
            "auth credential is limited to {MAX_AUTH_TOKEN_BYTES} bytes"
        );
        let mut auth_headers = self.auth_headers.write().await;
        let key = (owner.to_string(), session_name.to_string(), origin.clone());
        anyhow::ensure!(
            auth_headers.contains_key(&key) || auth_headers.len() < MAX_HTTPFLOW_SESSION_ORIGINS,
            "httpflow has reached its limit of {MAX_HTTPFLOW_SESSION_ORIGINS} stored auth entries. Use clear_session for an unused session before storing another."
        );
        auth_headers.insert(key, (header_name.clone(), value));
        drop(auth_headers);
        self.mark_identities_dirty(owner).await;
        Ok(ToolOutput::new(format!(
            "Auth stored for session '{session_name}' on {origin}: header {header_name} \
             ({value_len} chars) will be attached automatically to same-origin requests \
             in this session. The value is not echoed; reference the session, not the token."
        )))
    }

    /// Seed a named session with cookies captured outside httpflow —
    /// typically the browser's cookies for a target the agent already
    /// logged into interactively, where re-running the login through
    /// httpflow is impractical (SSO, MFA, federated identity). The
    /// cookies bind to the origin of `url` and land in exactly the jar
    /// later same-origin requests in this session draw from: the jar
    /// key is (owner, session, origin), the same scoping the tool's
    /// own `Set-Cookie` captures get, so an imported cookie can never
    /// be attached to a different origin. Cookie values are
    /// credentials: they are stored, never logged and never echoed —
    /// the confirmation reports the origin, the count and the cookie
    /// names only, like `set_auth`.
    async fn import_cookies(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .context("import_cookies requires `url` (its origin binds the imported cookies)")?;
        let parsed = Url::parse(url).context(format!("Invalid URL: {url}"))?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none(),
            "import_cookies requires an HTTP(S) URL without embedded credentials"
        );
        super::scope::enforce_call(ctx, self.name(), &json!({"url": url}))
            .map_err(anyhow::Error::msg)?;

        let mut cookies: Vec<(String, String)> = Vec::new();
        if let Some(list) = &params.import_cookies {
            anyhow::ensure!(
                list.len() <= MAX_IMPORTED_COOKIES,
                "too many cookies in one import (max {MAX_IMPORTED_COOKIES}); split the capture and retry"
            );
            for cookie in list {
                validate_imported_cookie(&cookie.name, &cookie.value)?;
                cookies.push((cookie.name.clone(), cookie.value.clone()));
            }
        }
        if let Some(header) = params.cookie_header.as_deref() {
            anyhow::ensure!(
                header.len() <= MAX_IMPORTED_COOKIE_HEADER_BYTES,
                "cookie_header exceeds the {}-byte import limit",
                MAX_IMPORTED_COOKIE_HEADER_BYTES
            );
            for pair in header.split(';') {
                let pair = pair.trim();
                if pair.is_empty() {
                    continue;
                }
                anyhow::ensure!(
                    cookies.len() < MAX_IMPORTED_COOKIES,
                    "too many cookies in one import (max {MAX_IMPORTED_COOKIES}); split the capture and retry"
                );
                let (name, value) = pair.split_once('=').ok_or_else(|| {
                    anyhow::anyhow!(
                        "a cookie_header entry has no '='; \
                         send \"name=value; name2=value2\""
                    )
                })?;
                cookies.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        anyhow::ensure!(
            cookies.len() <= MAX_IMPORTED_COOKIES,
            "too many cookies in one import (max {MAX_IMPORTED_COOKIES}); \
             filter the capture to the target domain first"
        );
        for (name, value) in &cookies {
            validate_imported_cookie(name, value)?;
        }

        let origin = parsed.origin().ascii_serialization();
        let jar = self
            .get_session_cookies(&ctx.session_id, session_name, url)
            .await?;
        let imported = cookies.len();
        let mut names: Vec<String> = Vec::new();
        {
            let mut jar = jar.write().await;
            let additional = cookies
                .iter()
                .map(|(name, _)| name)
                .collect::<std::collections::HashSet<_>>()
                .iter()
                .filter(|name| !jar.contains_key(**name))
                .count();
            anyhow::ensure!(
                jar.len() + additional <= MAX_SESSION_COOKIES,
                "cookie import would exceed the session cookie limit ({MAX_SESSION_COOKIES})"
            );
            for (name, value) in cookies {
                if !names.contains(&name) {
                    names.push(name.clone());
                }
                jar.insert(name.clone(), value.clone());
            }
        }
        names.sort();
        self.mark_identities_dirty(&ctx.session_id).await;

        // A `Domain` attribute widens the attachment set beyond the capture's
        // own origin. The cookies stay in this session's origin jar *and* are
        // registered under the declared domain, so `kdrive.example.com` gets
        // the cookie an operator captured on `.example.com`.
        if let Some(domain) = params
            .cookie_domain
            .as_deref()
            .map(str::trim)
            .filter(|domain| !domain.is_empty())
        {
            anyhow::ensure!(
                !domain.contains('/')
                    && !domain.contains(':')
                    && !domain.contains(char::is_whitespace),
                "cookie_domain must be a bare domain such as .example.com"
            );
            let host = parsed.host_str().unwrap_or_default();
            anyhow::ensure!(
                DomainCookie {
                    name: String::new(),
                    value: String::new(),
                    domain: domain.to_string(),
                }
                .matches_host(host),
                "cookie_domain {domain} does not cover {host}; a cookie cannot be attached \
                 to a host outside its declared domain"
            );
            let values: Vec<(String, String)> = {
                let jar = jar.read().await;
                names
                    .iter()
                    .filter_map(|name| jar.get(name).map(|value| (name.clone(), value.clone())))
                    .collect()
            };
            let mut store = self.domain_cookies.write().await;
            let key = (ctx.session_id.clone(), session_name.to_string());
            anyhow::ensure!(
                store.contains_key(&key) || store.len() < MAX_HTTPFLOW_SESSION_ORIGINS,
                "httpflow has reached its limit of {MAX_HTTPFLOW_SESSION_ORIGINS} cross-domain cookie sessions. Use clear_session for an unused session before importing another."
            );
            let entry = store.entry(key).or_default();
            // Replace rather than append: re-importing the same capture must not
            // grow the header with duplicates.
            entry.retain(|cookie| !values.iter().any(|(name, _)| name == &cookie.name));
            for (name, value) in values {
                entry.push(DomainCookie {
                    name,
                    value,
                    domain: domain.to_string(),
                });
            }
            return Ok(ToolOutput::new(format!(
                "Imported {imported} cookie(s) into session '{session_name}' for {origin}: {}. \
                 cookie_domain {domain} attaches them to every host that domain covers. \
                 Values are stored, never echoed.",
                names.join(", ")
            )));
        }

        Ok(ToolOutput::new(format!(
            "Imported {imported} cookie(s) into session '{session_name}' for {origin}: {}. \
             Values are stored, never echoed; they attach only to same-origin requests \
             in this session. Pass cookie_domain when the capture carried a Domain \
             attribute so sibling subdomains receive them too.",
            names.join(", ")
        )))
    }

    async fn clear_session(&self, session_name: &str, owner: &str) -> Result<ToolOutput> {
        let mut sessions = self.sessions.write().await;
        sessions
            .retain(|(session_owner, name, _), _| session_owner != owner || name != session_name);
        drop(sessions);
        self.auth_headers
            .write()
            .await
            .retain(|(session_owner, name, _), _| session_owner != owner || name != session_name);
        // A cleared session must forget its observations too: a stale
        // `previous_status` or cached identity would describe a credential
        // that no longer exists and could make the next request look like a
        // session transition.
        self.observations
            .write()
            .await
            .retain(|(session_owner, name, _), _| session_owner != owner || name != session_name);
        self.domain_cookies
            .write()
            .await
            .retain(|(session_owner, name), _| session_owner != owner || name != session_name);
        self.mark_identities_dirty(owner).await;
        Ok(ToolOutput::new(format!(
            "Session '{}' cleared. Cookies and stored auth deleted (including the persisted copy).",
            session_name
        )))
    }

    /// Resolve and cache "which account is this session?" from a cheap JSON
    /// identity endpoint.
    ///
    /// `show_cookies` is where the answer belongs, because the question it
    /// replaces — "are these two sessions the same user?" — was previously
    /// answered by comparing behaviour, and got it wrong. One request, cached
    /// per session and origin, is cheaper than the four turns of inference it
    /// replaces. Only the session's own cookies are sent; no other credential
    /// is involved, and the identity value is truncated so a full profile
    /// cannot end up in the transcript.
    async fn resolve_identity(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<Option<String>> {
        let Some(identity_url) = params.identity_url.as_deref() else {
            return Ok(None);
        };
        let parsed =
            Url::parse(identity_url).context("identity_url must be an absolute HTTP(S) URL")?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
            "identity_url must be an absolute HTTP(S) URL"
        );
        super::scope::enforce_call(ctx, self.name(), &json!({ "url": identity_url }))
            .map_err(anyhow::Error::msg)?;
        let origin = parsed.origin().ascii_serialization();
        let key = (
            ctx.session_id.clone(),
            session_name.to_string(),
            origin.clone(),
        );
        {
            let observations = self.observations.read().await;
            if let Some(observation) = observations.get(&key)
                && observation.identity_source.as_deref() == Some(identity_url)
                && let Some(identity) = observation.identity.clone()
            {
                return Ok(Some(identity));
            }
        }

        let jar = self
            .get_session_cookies(&ctx.session_id, session_name, identity_url)
            .await?;
        let mut request = self.client.get(identity_url);
        {
            let jar = jar.read().await;
            if !jar.is_empty() {
                let cookie_header: Vec<String> = jar
                    .iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect();
                request = request.header("cookie", cookie_header.join("; "));
            }
        }
        let response = request
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .context(format!("identity check against {identity_url} failed"))?;
        let status = status_from_response(&response);
        let body = read_response_body(response).await?;
        // A non-2xx identity endpoint usually means the session is not
        // authenticated on this origin. Say that here rather than returning an
        // empty identity, which would look like "no account information"
        // instead of "this session is not signed in".
        anyhow::ensure!(
            (200..300).contains(&status),
            "identity check against {identity_url} returned HTTP {status}; the session is \
             probably not authenticated on {origin}. Re-run the sign-in and import the \
             cookies again before comparing sessions."
        );
        let identity = extract_identity_hint(&body).ok_or_else(|| {
            anyhow::anyhow!(
                "identity check against {identity_url} returned HTTP {status} but no \
                 recognisable account identifier (looked for id/login/email/account fields). \
                 Point identity_url at an endpoint whose JSON identifies the account."
            )
        })?;

        let mut observations = self.observations.write().await;
        let entry = observations.entry(key).or_default();
        entry.identity = Some(identity.clone());
        entry.identity_source = Some(identity_url.to_string());
        drop(observations);
        self.mark_identities_dirty(&ctx.session_id).await;
        Ok(Some(identity))
    }

    /// Report a session's cookies compactly.
    ///
    /// The jar is a *presence and identity* view by default: name, domain and
    /// a short SHA-256 prefix of the value. Full values are available with
    /// `include_values:true`, and `cookie_name` narrows to one cookie.
    ///
    /// The old output printed every value. A 32-cookie production jar cost
    /// roughly 2k tokens per refresh, four times in the measured session, and
    /// the model rarely needed the values — it needed to know which cookies
    /// existed and whether one had changed. Values are secrets: they belong in
    /// the jar, not in the transcript.
    async fn show_cookies(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let owner = ctx.session_id.as_str();
        let sessions = self.sessions.read().await;
        let matching: Vec<_> = sessions
            .iter()
            .filter(|((session_owner, name, _), _)| session_owner == owner && name == session_name)
            .map(|((_, _, origin), jar)| (origin.clone(), Arc::clone(jar)))
            .collect();
        drop(sessions);
        if matching.is_empty() {
            return Ok(ToolOutput::new(format!(
                "Session '{}': not found (no requests made yet).",
                session_name
            )));
        }
        let include_values = params.include_values.unwrap_or(false);
        let only_name = params.cookie_name.as_deref();
        // Resolve identity before printing, so a failed identity check is a
        // clear error instead of a silently absent line. Cached per session.
        let identity_line = if params.identity_url.is_some() {
            match self.resolve_identity(params, session_name, ctx).await {
                Ok(Some(identity)) => Some(format!("session_identity: {identity}\n")),
                Ok(None) => None,
                Err(error) => Some(format!("session_identity: unavailable — {error}\n")),
            }
        } else {
            None
        };
        let mut output = format!("Session '{}': cookies by origin\n", session_name);
        if let Some(saved_at) = self.restored_at.read().await.get(owner).copied() {
            let age_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|now| now.as_secs().saturating_sub(saved_at))
                .unwrap_or(0);
            output.push_str(&format!(
                "identity_restored: this session's identities were restored from disk \
                 (saved {} ago). A restored cookie may have expired or been superseded; \
                 verify with identity_url before drawing authz conclusions.\n",
                identity_store::format_age(age_secs)
            ));
        }
        if let Some(line) = &identity_line {
            output.push_str(line);
        }
        let mut shown = 0usize;
        let mut hidden = 0usize;
        for (origin, jar) in matching {
            let jar = jar.read().await;
            output.push_str(&format!("\n{}: {} cookies\n", origin, jar.len()));
            let mut keys: Vec<&String> = jar
                .keys()
                .filter(|key| only_name.is_none_or(|wanted| key.as_str() == wanted))
                .collect();
            keys.sort();
            for key in keys {
                let Some(value) = jar.get(key) else { continue };
                shown += 1;
                if include_values {
                    output.push_str(&format!("  {key}={value}\n"));
                } else {
                    output.push_str(&format!(
                        "  {key} (len {}, sha256 {})\n",
                        value.len(),
                        value_fingerprint(value)
                    ));
                }
            }
            // Rotation is reported per origin: a value the last response on
            // *this* origin replaced is the difference between "the cookie is
            // still valid" and "a second login superseded this session".
            let observations = self.observations.read().await;
            if let Some(observation) =
                observations.get(&(owner.to_string(), session_name.to_string(), origin.clone()))
            {
                if observation.last_rotated_names.is_empty() {
                    output.push_str("  rotated_since_last_request: false\n");
                } else {
                    output.push_str(&format!(
                        "  rotated_since_last_request: true ({})\n",
                        observation.last_rotated_names.join(", ")
                    ));
                }
                if !observation.last_set_cookie_names.is_empty() {
                    output.push_str(&format!(
                        "  last_set_cookie: {}\n",
                        observation.last_set_cookie_names.join(", ")
                    ));
                }
            }
            drop(observations);
            hidden += jar.len().saturating_sub(shown);
        }
        if hidden > 0 && only_name.is_some() {
            output.push_str(&format!(
                "\n({hidden} other cookie(s) hidden by cookie_name filter)\n"
            ));
        }
        if !include_values {
            output.push_str(
                "\nValues are redacted (len + sha256 prefix). \
                 Pass include_values:true for full values, or cookie_name to narrow to one cookie.\n",
            );
        }
        Ok(ToolOutput::new(output))
    }

    /// Detect a likely bot-protection challenge, not a CDN serving ordinary
    /// content.
    ///
    /// This verdict is **advisory** — the caller returns the response either
    /// way and attaches the result as `challenge_suspected`. That matters for
    /// how confident the rule may be. The previous version matched a provider
    /// name *anywhere* in the document, so a page mentioning Cloudflare in a
    /// footer, an SPA shell that lazy-loads a CDN helper, and any JSON body
    /// containing the word "challenge" were all flagged. Four genuine 200s
    /// were discarded in one live session as a result.
    ///
    /// A challenge is now recognised only by evidence a challenge page
    /// actually carries:
    /// * an explicit `cf-mitigated: challenge` header, or
    /// * a multi-word challenge phrase (`checking your browser`) in a
    ///   document that could be an interstitial — an HTML-ish content type,
    ///   or no content type with markup present. The same phrase quoted by
    ///   a JSON API or a text/markdown document is content, not a challenge,
    ///   and must not flag, or
    /// * a challenge script path / widget on an *interstitial-sized* body.
    ///   Challenge pages are a few KB; the 100 KB+ application bundle that
    ///   also links the challenge script is ordinary content, not a challenge.
    ///
    /// A bare provider name is never sufficient.
    fn detect_bot_protection(status: u16, body: &str, headers: &HashMap<String, String>) -> bool {
        let explicit_challenge_header = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("cf-mitigated")
                && value.trim().eq_ignore_ascii_case("challenge")
        });
        if explicit_challenge_header {
            return true;
        }

        // Bounded head scan for the phrase tier. The previous
        // version lowercased the entire body (up to 5 MB) before
        // any size gate, on every response. Challenge phrases are
        // interstitial text and appear in the head of the document;
        // scanning the first 64 KiB keeps the verdict for every
        // realistic challenge page. Behaviour change, deliberate:
        // a phrase that appears only past 64 KiB (or straddles the
        // bound) no longer flags — that shape is application
        // content quoting the phrase, which the phrase tier was
        // already trying not to flag.
        const CHALLENGE_PHRASE_SCAN_BYTES: usize = 64 * 1024;
        let mut head_end = body.len().min(CHALLENGE_PHRASE_SCAN_BYTES);
        while head_end > 0 && !body.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let head = &body[..head_end];

        // Multi-word phrases an interstitial says and an application does
        // not — but only in a document that could be an interstitial.
        // JSON APIs and text/markdown docs quote these phrases (support
        // articles, status payloads, error catalogues); flagging them
        // teaches the caller to ignore the annotation. Safe regardless of
        // body size once the gate passes.
        let interstitial_phrase = Self::challenge_phrase_document(headers, head)
            && [
                "checking your browser",
                "verify you are human",
                "are you a robot",
                "enable javascript and cookies to continue",
                "please complete the security check",
                "attention required! | cloudflare",
            ]
            .iter()
            .any(|phrase| contains_ascii_ci(head, phrase));
        if interstitial_phrase {
            return true;
        }

        // Challenge artefacts only count in an interstitial-sized document.
        const CHALLENGE_PAGE_MAX_BYTES: usize = 32 * 1024;
        if body.len() > CHALLENGE_PAGE_MAX_BYTES {
            return false;
        }

        let challenge_artifact = [
            "cf-chl-",
            "/cdn-cgi/challenge-platform",
            "distil_r_captcha",
            "px-captcha",
            "_incapsula_resource",
        ]
        .iter()
        .any(|marker| contains_ascii_ci(body, marker));
        if challenge_artifact {
            return true;
        }

        // A captcha widget on a text-sparse page with a block status. The word
        // "captcha" alone is not enough: legitimate forms embed one.
        let captcha_marker = contains_ascii_ci(body, "captcha")
            && ["verify", "challenge", "human", "robot", "blocked"]
                .iter()
                .any(|word| contains_ascii_ci(body, word));
        // `take(200)`: sparsity only needs to know whether a 200th
        // word exists, not the full count.
        let sparse = body.split_whitespace().take(200).count() < 200;
        let blocked_status = matches!(status, 403 | 429 | 503);
        captcha_marker && sparse && blocked_status
    }

    /// Whether the response could be an HTML interstitial document, for
    /// the phrase tier of [`Self::detect_bot_protection`].
    ///
    /// An HTML-ish content type passes outright. A present non-HTML type
    /// (JSON, plain text, markdown, …) never does, however the body
    /// quotes a challenge phrase. With no content type at all, the body
    /// itself must carry markup — a bare phrase in an untyped payload is
    /// as likely an API message as a challenge. `body_head` is the
    /// bounded head the phrase tier scans.
    fn challenge_phrase_document(headers: &HashMap<String, String>, body_head: &str) -> bool {
        let content_type = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.trim());
        match content_type {
            Some(value) if !value.is_empty() => {
                let media_type = value.split(';').next().unwrap_or_default().trim();
                media_type.eq_ignore_ascii_case("text/html")
                    || media_type.eq_ignore_ascii_case("application/xhtml+xml")
            }
            _ => [
                "<html",
                "<!doctype",
                "<head",
                "<body",
                "<title",
                "<script",
                "<div",
            ]
            .iter()
            .any(|marker| contains_ascii_ci(body_head, marker)),
        }
    }
}

/// Validate a response cookie before it enters the manually serialised jar.
/// Only RFC cookie-octets are retained; semicolons, spaces and controls cannot
/// safely survive the request-cookie serialization used by this tool.
fn validate_response_cookie(name: &str, value: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name.len() <= MAX_IMPORTED_COOKIE_NAME_LEN
            && name.bytes().all(is_cookie_name_byte),
        "response cookie name is not a valid cookie name"
    );
    anyhow::ensure!(
        value.len() <= MAX_IMPORTED_COOKIE_VALUE_LEN
            && value.bytes().all(|byte| {
                byte == b'!'
                    || (b'#'..=b'+').contains(&byte)
                    || (b'-'..=b':').contains(&byte)
                    || (b'<'..=b'[').contains(&byte)
                    || (b']'..=b'~').contains(&byte)
            }),
        "response cookie value exceeds the safe cookie value limit"
    );
    Ok(())
}

/// Validate one externally captured cookie before it enters a
/// session jar. The jar is later serialised by hand into a `Cookie`
/// header (`name=value; name2=value2`), so anything that could break
/// that framing — a separator or a control character in the name, a
/// `;` or control character in the value — is rejected here, at the
/// boundary, rather than corrupting or splitting a later request's
/// header. Error messages name the rule, never the value.
fn validate_imported_cookie(name: &str, value: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name.len() <= MAX_IMPORTED_COOKIE_NAME_LEN
            && name.bytes().all(is_cookie_name_byte),
        "imported cookie name {name:?} is not a valid cookie name \
         (letters, digits and !#$%&'*+-.^_`|~ only)"
    );
    anyhow::ensure!(
        value.len() <= MAX_IMPORTED_COOKIE_VALUE_LEN
            && !value.bytes().any(|b| b == b';' || b < 0x20 || b == 0x7f),
        "imported cookie {name:?} has a value that cannot be stored safely \
         (no ';' or control characters, max {MAX_IMPORTED_COOKIE_VALUE_LEN} bytes)"
    );
    Ok(())
}

/// RFC 7230 `token` characters — the legal cookie-name alphabet,
/// which by construction excludes `=`, `;`, whitespace and controls.
fn is_cookie_name_byte(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
        | b'^' | b'_' | b'`' | b'|' | b'~'
        | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z')
}

/// Strip the XSSI (cross-site script inclusion) prefix some JSON
/// APIs prepend to every response: `)]}'` followed by a line break
/// (some deployments insert a comma first: `)]}',`). Large
/// federated web apps whose APIs answer with protobuf-shaped JSON
/// are the common source. The prefix exists to stop the body being
/// executed as a script; to a JSON parser it is garbage that fails
/// the parse, which is how agents end up hand-stripping it inside
/// browser eval. Returns the body without the prefix when the
/// framing is present, `None` otherwise — a body that merely starts
/// with similar bytes but has no line break after them is not
/// XSSI-framed and is left untouched.
fn strip_xssi_prefix(body: &str) -> Option<&str> {
    let rest = body.strip_prefix(")]}'")?;
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    rest.strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn status_from_response(response: &reqwest::Response) -> u16 {
    response.status().as_u16()
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "",
    }
}

/// Default response-body characters displayed on the hunt path.
/// The measured run dumped 108–126 KB bodies into context to check
/// one cookie header; 8 KB decides the next probe, and anything
/// larger needs an explicit `max_body_chars` request.
const DEFAULT_DISPLAY_BODY_CHARS: usize = 8192;

/// Strip `<style>…</style>` and `<script>…</script>` blocks from a
/// response body before display, replacing each with a one-line
/// marker naming the bytes removed. Tags are matched
/// case-insensitively; an unclosed block is cut at the body end.
/// The marker keeps the display honest about what was hidden: a
/// proof that lived inside a script block is not silently gone, it
/// is named as removed (use `max_body_chars` with a targeted range
/// to read it).
fn strip_style_script(body: &str) -> std::borrow::Cow<'_, str> {
    // Single pass over the bytes with ASCII case-insensitive tag
    // matching. The previous implementation lowercased the entire
    // remaining body for every block found — quadratic on a
    // script-heavy multi-megabyte page. A body with no script/style
    // block is borrowed, not copied: display truncation then reads
    // the original instead of a multi-megabyte duplicate.
    let bytes = body.as_bytes();
    if find_open_tag(bytes, 0).is_none() {
        return std::borrow::Cow::Borrowed(body);
    }
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some((start, tag)) = find_open_tag(bytes, cursor) else {
            out.push_str(&body[cursor..]);
            break;
        };
        out.push_str(&body[cursor..start]);
        let Some(close_bracket) = bytes[start..].iter().position(|b| *b == b'>') else {
            out.push_str(&format!("\n[stripped <{tag}> block: unclosed]\n"));
            return std::borrow::Cow::Owned(out);
        };
        let content_start = start + close_bracket + 1;
        let close_tag: &[u8] = if tag == "style" {
            b"</style>"
        } else {
            b"</script>"
        };
        match find_ascii_ci(bytes, close_tag, content_start) {
            Some(end) => {
                out.push_str(&stripped_block_annotation(
                    tag,
                    &body[content_start..end],
                    end - content_start,
                ));
                cursor = end + close_tag.len();
            }
            None => {
                out.push_str(&stripped_block_annotation(
                    tag,
                    &body[content_start..],
                    body.len() - content_start,
                ));
                return std::borrow::Cow::Owned(out);
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Earliest `<script` / `<style` (ASCII case-insensitive) at or after
/// `from`, as `(byte index, tag name)`. Matching the bare prefix, not a
/// word boundary, preserves the previous stripper's semantics.
fn find_open_tag(bytes: &[u8], from: usize) -> Option<(usize, &'static str)> {
    let mut i = from;
    while i < bytes.len() {
        let lt = bytes[i..].iter().position(|b| *b == b'<')? + i;
        let rest = &bytes[lt + 1..];
        if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case(b"script") {
            return Some((lt, "script"));
        }
        if rest.len() >= 5 && rest[..5].eq_ignore_ascii_case(b"style") {
            return Some((lt, "style"));
        }
        i = lt + 1;
    }
    None
}

/// First ASCII case-insensitive occurrence of `needle` at or after
/// `from`. `needle` must start with `<` (both callers' close tags do),
/// so the scan only compares at `<` positions.
fn find_ascii_ci(bytes: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    debug_assert_eq!(needle.first(), Some(&b'<'));
    let mut i = from;
    while i + needle.len() <= bytes.len() {
        let lt = bytes[i..].iter().position(|b| *b == b'<')? + i;
        if lt + needle.len() > bytes.len() {
            return None;
        }
        if bytes[lt..lt + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(lt);
        }
        i = lt + 1;
    }
    None
}

/// Annotation replacing a stripped `<style>`/`<script>` block.
///
/// Script blocks carry an excerpt of their content. Stripping them
/// silently made reflected XSS read as absent: the marker was in the
/// response, inside the one block type the display removed, and the
/// annotation said only how many chars went away. A short excerpt
/// (the whole block when it is small, as reflected payloads are)
/// keeps the marker visible; `raw:true` remains the full-body path.
fn stripped_block_annotation(tag: &str, content: &str, removed: usize) -> String {
    if tag != "script" {
        return format!("\n[stripped <{tag}> block: {removed} chars removed]\n");
    }
    const EXCERPT_CHARS: usize = 240;
    let trimmed = content.trim();
    let excerpt: String = trimmed.chars().take(EXCERPT_CHARS).collect();
    if excerpt.is_empty() {
        return format!("\n[stripped <script> block: {removed} chars removed]\n");
    }
    // Existence of a 241st char, not a full count of a possibly
    // megabyte-sized script block.
    let ellipsis = if trimmed.chars().nth(EXCERPT_CHARS).is_some() {
        "…"
    } else {
        ""
    };
    format!(
        "\n[stripped <script> block: {removed} chars removed; excerpt: {excerpt}{ellipsis} — raw:true for the full body]\n"
    )
}

fn truncate_body(body: &str, max_chars: usize) -> String {
    // Byte length bounds char count, so a body that fits by bytes
    // fits by chars with no scan at all. Otherwise count chars
    // exactly once (the notice names the total); the kept prefix is
    // then a slice, not a re-collected char stream. Output is
    // byte-identical to the previous three-scan version.
    if body.len() <= max_chars {
        return body.to_string();
    }
    let total_chars = body.chars().count();
    if total_chars <= max_chars {
        body.to_string()
    } else if max_chars <= 3 {
        ".".repeat(max_chars)
    } else {
        // Explicit cap annotation: a marker past the cap must read as
        // "unknown", never as a negative result.
        let notice = format!(
            "...\n\n[truncated, {total_chars} chars total; display capped at {max_chars} chars — content past the cap is unknown, not absent; raise max_body_chars or narrow the request]"
        );
        let notice_chars = notice.chars().count();
        if notice_chars >= max_chars {
            return notice.chars().take(max_chars).collect();
        }
        let keep_chars = max_chars - notice_chars;
        let keep_bytes = body
            .char_indices()
            .nth(keep_chars)
            .map(|(index, _)| index)
            .unwrap_or(body.len());
        format!("{}{}", &body[..keep_bytes], notice)
    }
}

mod identity_store;

#[cfg(test)]
#[path = "httpflow/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "httpflow/forwarded_header_lab_tests.rs"]
mod forwarded_header_lab_tests;

#[cfg(test)]
mod audit_fix_tests {
    use super::*;

    fn part(value: Value) -> MultipartPart {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn multipart_encoding_is_byte_exact() {
        let parts = vec![
            part(json!({"name": "title", "value": "hello"})),
            part(json!({
                "name": "file",
                "filename": "shell.php",
                "content_type": "application/x-php",
                "value": "<?php echo 1; ?>"
            })),
            part(json!({
                "name": "blob",
                "filename": "a.bin",
                "content_base64": "AAEC"
            })),
        ];
        let body = encode_multipart(&parts, "BOUNDARY").unwrap();
        let text = String::from_utf8_lossy(&body);
        assert_eq!(
            text,
            "--BOUNDARY\r\n\
             Content-Disposition: form-data; name=\"title\"\r\n\r\n\
             hello\r\n\
             --BOUNDARY\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"shell.php\"\r\n\
             Content-Type: application/x-php\r\n\r\n\
             <?php echo 1; ?>\r\n\
             --BOUNDARY\r\n\
             Content-Disposition: form-data; name=\"blob\"; filename=\"a.bin\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n\
             \u{0}\u{1}\u{2}\r\n\
             --BOUNDARY--\r\n"
        );
    }

    #[test]
    fn multipart_rejects_unencodable_parts() {
        // Header injection through a field name or filename.
        assert!(
            encode_multipart(
                &[part(json!({"name": "a\r\nInjected: 1", "value": "x"}))],
                "B"
            )
            .is_err()
        );
        assert!(
            encode_multipart(
                &[part(json!({"name": "f", "filename": "a\"b", "value": "x"}))],
                "B"
            )
            .is_err()
        );
        assert!(encode_multipart(&[], "B").is_err());
        let (boundary, body) =
            multipart_boundary(&[part(json!({"name": "f", "value": "x"}))]).unwrap();
        assert!(String::from_utf8_lossy(&body).contains(&boundary));
    }

    #[test]
    fn oracle_metadata_is_echoed_only_when_declared() {
        let absent: HttpFlowInput =
            serde_json::from_value(json!({"action": "race", "url": "https://lab.example"}))
                .unwrap();
        assert_eq!(absent.oracle_metadata(10), None);

        let declared: HttpFlowInput = serde_json::from_value(json!({
            "action": "race",
            "url": "https://lab.example",
            "oracle_baseline": "403 / 512 bytes / 'not found'",
            "oracle_discriminator": "status",
        }))
        .unwrap();
        assert_eq!(
            declared.oracle_metadata(10),
            Some(json!({
                "baseline": "403 / 512 bytes / 'not found'",
                "discriminator": "status",
                "request_count": 10,
            }))
        );

        // Half-declared stays visible as a null, not silently completed.
        let half: HttpFlowInput = serde_json::from_value(json!({
            "oracle_discriminator": "size",
        }))
        .unwrap();
        assert_eq!(
            half.oracle_metadata(2),
            Some(json!({"baseline": null, "discriminator": "size", "request_count": 2}))
        );
    }

    #[test]
    fn race_bounds_are_bounded() {
        assert_eq!(MIN_RACE_COUNT, 2);
        assert_eq!(MAX_RACE_COUNT, 32);
        assert!((MIN_RACE_COUNT..=MAX_RACE_COUNT).contains(&10));
        assert!(!(MIN_RACE_COUNT..=MAX_RACE_COUNT).contains(&1));
        assert!(!(MIN_RACE_COUNT..=MAX_RACE_COUNT).contains(&1000));
    }
    #[test]
    fn stripped_script_echoes_its_marker() {
        // Reflected-XSS shape: the marker lives inside the script
        // block the default display strips. It must stay visible.
        let body = "<p>hi</p><script>var m='acxss7f3a';alert(m)</script><p>bye</p>";
        let stripped = strip_style_script(body);
        assert!(stripped.contains("acxss7f3a"), "{stripped}");
        assert!(stripped.contains("raw:true"), "{stripped}");
        // Style blocks stay count-only.
        let styled = strip_style_script("<style>.acxss7f3a{color:red}</style>ok");
        assert!(!styled.contains("acxss7f3a"), "{styled}");
    }

    #[test]
    fn challenge_phrase_scan_is_bounded_to_the_head() {
        let headers = HashMap::from([("content-type".to_string(), "text/html".to_string())]);
        // Phrase in the head of a large document: still flagged,
        // case-insensitively, without lowercasing the body.
        let head_phrase = format!(
            "<html><body>CHECKING YOUR BROWSER {}</body></html>",
            "x".repeat(200_000)
        );
        assert!(HttpFlowTool::detect_bot_protection(
            200,
            &head_phrase,
            &headers
        ));
        // Documented behaviour change: a phrase appearing only past
        // the 64 KiB head bound is application content quoting it,
        // not an interstitial, and no longer flags.
        let late_phrase = format!(
            "<html><body>{} checking your browser</body></html>",
            "x".repeat(200_000)
        );
        assert!(!HttpFlowTool::detect_bot_protection(
            200,
            &late_phrase,
            &headers
        ));
    }

    #[test]
    fn truncate_body_matches_reference_on_multibyte_and_edges() {
        fn reference(body: &str, max_chars: usize) -> String {
            if body.chars().count() <= max_chars {
                body.to_string()
            } else if max_chars <= 3 {
                ".".repeat(max_chars)
            } else {
                let notice = format!(
                    "...\n\n[truncated, {} chars total; display capped at {} chars — content past the cap is unknown, not absent; raise max_body_chars or narrow the request]",
                    body.chars().count(),
                    max_chars
                );
                let notice_chars = notice.chars().count();
                if notice_chars >= max_chars {
                    return notice.chars().take(max_chars).collect();
                }
                let truncated: String = body.chars().take(max_chars - notice_chars).collect();
                format!("{truncated}{notice}")
            }
        }
        let bodies = [
            String::new(),
            "hello".to_string(),
            "héllo→wörld".repeat(50),
            "x".repeat(9_000),
            "é".repeat(9_000),
        ];
        for body in &bodies {
            for cap in [0, 1, 3, 4, 50, 200, 8_192, 100_000] {
                assert_eq!(truncate_body(body, cap), reference(body, cap), "cap {cap}");
            }
        }
    }

    #[test]
    fn strip_without_blocks_borrows_the_body() {
        assert!(matches!(
            strip_style_script("plain <b>text</b>"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert!(matches!(
            strip_style_script("a<script>x</script>b"),
            std::borrow::Cow::Owned(_)
        ));
    }

    #[test]
    fn truncation_notice_names_the_cap_and_the_unknown() {
        let body = "x".repeat(9_000);
        let shown = truncate_body(&body, 8_192);
        assert!(shown.contains("9000 chars total"), "{:.80}", shown);
        assert!(shown.contains("capped at 8192"), "{:.80}", shown);
        assert!(shown.contains("unknown, not absent"));
        assert!(shown.chars().count() <= 8_192);
    }

    #[test]
    fn schema_and_description_advertise_raw_and_hunt_primitives() {
        let tool = HttpFlowTool::new();
        let schema = tool.parameters_schema();
        let props = schema["properties"].as_object().expect("properties");
        for key in [
            "raw",
            "allow_challenge",
            "multipart",
            "race_count",
            "oracle_baseline",
        ] {
            assert!(props.contains_key(key), "schema missing {key}");
        }
        let description = tool.description();
        // All three escape hatches must be in the description the model
        // reads, not only in schema property text: raw body,
        // allow_challenge, and partial (truncated/error-status) return.
        for term in [
            "raw:true",
            "allow_challenge:true",
            "Partial results are returned",
            "multipart",
            "race_count",
            "oracle_baseline",
        ] {
            assert!(description.contains(term), "description missing {term}");
        }
        // `raw` un-strips the body only; the schema must not let it read
        // as the way to silence the challenge annotation.
        let raw_description = props["raw"]["description"]
            .as_str()
            .expect("raw description");
        assert!(
            raw_description.contains("does not suppress the challenge_suspected annotation"),
            "{raw_description}"
        );
        assert!(
            raw_description.contains("allow_challenge:true"),
            "{raw_description}"
        );
    }
}
