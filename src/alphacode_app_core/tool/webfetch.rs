use super::{Tool, ToolContext, ToolOutput};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MAX_SIZE: usize = 5 * 1024 * 1024; // 5MB
/// Cap on the text handed back to the model. Full pages routinely exceed 150 KB
/// (~40k tokens) which is rarely worth the context budget.
const MAX_OUTPUT_BYTES: usize = 30_000;
/// Links whose target exceeds this length are rendered as their anchor text
/// only. Long URLs are typically encoded payloads (pre-filled editors, tracking
/// parameters, data URIs) whose cost far exceeds their navigational value.
const MAX_URL_CHARS: usize = 300;
const DEFAULT_TIMEOUT: u64 = 30;
const MAX_TIMEOUT: u64 = 120;
const DNS_SAFETY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_DNS_SAFETY_CHECKS: usize = 8;
/// Redirect hops followed by hand, each one re-checked against the SSRF guard.
const MAX_REDIRECTS: usize = 5;

/// User-Agent strings tried in order when anti-bot challenges are detected.
/// The first is a generic bot UA (fast, low footprint); subsequent ones mimic
/// real browsers to bypass Cloudflare/bot-detection heuristics.
///
/// Windows-host user agents only. A shipped Windows executable that also
/// carries macOS/X11/iOS browser user-agent literals is a common
/// false-positive marker for generic malware heuristics (it is what
/// infostealer toolkits rotate to blend in), and this program never needs a
/// non-Windows client identity for a Cloudflare retry.
const USER_AGENTS: &[&str] = &[
    "Mozilla/5.0 (compatible; AlphacodeBot)",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0",
];

/// Parse the IP literal spellings a resolver will accept, or `None` if the
/// host is a real name.
///
/// The SSRF guard used to `split('.')` and bail out on anything that was not
/// exactly four dotted decimal octets, which meant every alternative spelling
/// the OS happily connects to was classified "public":
///
/// * `127.1`            (short form)
/// * `0x7f.0.0.1`      (hex octets)
/// * `2130706433`       (whole 32-bit value)
/// * `0177.0.0.1`       (octal octets)
/// * `::ffff:127.0.0.1` (IPv4-mapped IPv6)
/// * `127.0.0.1.nip.io` (a name that resolves to loopback — caught by the
///   string checks, but only for known suffixes)
///
/// Returns the parsed address so the range checks below apply to the real
/// value rather than the textual form.
fn parse_ip_literal(host: &str) -> Option<std::net::IpAddr> {
    let h = host.trim();
    if h.is_empty() {
        return None;
    }
    // Bracketed IPv6, e.g. `[::1]`.
    let unbracketed = h
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(h);

    // Anything containing a letter that is not a hex digit (`example.com`)
    // is a name, not an IP literal. Hex IPv6 and hex octets still get through.
    if let Ok(addr) = unbracketed.parse::<std::net::IpAddr>() {
        return Some(addr);
    }
    parse_legacy_dotted(unbracketed)
}

/// Parse the pre-IPv6 numeric forms: `a`, `a.b`, `a.b.c`, `a.b.c.d`, each part
/// decimal / hex (`0x..`) / octal (leading `0`).
fn parse_legacy_dotted(s: &str) -> Option<std::net::IpAddr> {
    let mut nums = [0u32; 4];
    let mut len = 0;
    for part in s.split('.') {
        if len == nums.len() {
            return None;
        }
        nums[len] = parse_octet(part)?;
        len += 1;
    }
    if len == 0 {
        return None;
    }
    // `inet_aton(3)` semantics: the trailing part absorbs all remaining bytes,
    // big-endian. So `127.1` is `127.0.0.1`, not a right-aligned fill. Getting
    // this wrong matters — a mis-parsed loopback literal would be classified
    // "public" and let an SSRF straight through.
    let octets = match len {
        // Whole 32-bit value: `2130706433` == 127.0.0.1
        1 => {
            // `parse_octet` already yields `u32`, and both of its parsers
            // (`u32::from_str_radix(..).ok()` and `parse::<u32>()`) return
            // `None` on overflow, which the caller propagates with `?`. So
            // every element of `nums` fits in 32 bits by construction and an
            // explicit range check here can never fire.
            nums[0].to_be_bytes()
        }
        2 => {
            let (a, b) = (nums[0], nums[1]);
            if a > 0xFF || b > 0x00FF_FFFF {
                return None;
            }
            [a as u8, (b >> 16) as u8, (b >> 8) as u8, b as u8]
        }
        3 => {
            let (a, b, c) = (nums[0], nums[1], nums[2]);
            if a > 0xFF || b > 0xFF || c > 0xFFFF {
                return None;
            }
            [a as u8, b as u8, (c >> 8) as u8, c as u8]
        }
        _ => {
            let (a, b, c, d) = (nums[0], nums[1], nums[2], nums[3]);
            if a > 0xFF || b > 0xFF || c > 0xFF || d > 0xFF {
                return None;
            }
            [a as u8, b as u8, c as u8, d as u8]
        }
    };
    Some(std::net::IpAddr::V4(std::net::Ipv4Addr::from(octets)))
}

fn parse_octet(p: &str) -> Option<u32> {
    if p.is_empty() {
        return None;
    }
    if let Some(hex) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok();
    }
    if p.len() > 1 && p.starts_with('0') && p.bytes().all(|byte| byte.is_ascii_digit()) {
        return u32::from_str_radix(&p[1..], 8).ok();
    }
    p.parse::<u32>().ok()
}

/// Whether an address is loopback, private, link-local, or unspecified —
/// anything that must never be reachable from a user-supplied URL.
fn is_non_public_addr(addr: std::net::IpAddr) -> bool {
    match addr {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                // 169.254.0.0/16 is covered by is_link_local, but AWS/GCP
                // metadata lives at 169.254.169.254 specifically.
                || v4.octets()[0] == 169
                && v4.octets()[1] == 254
                // Carrier-grade NAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
                // 0.0.0.0/8 "this network"
                || v4.octets()[0] == 0
                // 240.0.0.0/4 reserved, incl. 255.255.255.255
                || v4.octets()[0] >= 240
                // Shared address space 100.64/10 handled above; benchmarking
                // 198.18.0.0/15
                || (v4.octets()[0] == 198 && (18..=19).contains(&v4.octets()[1]))
        }
        std::net::IpAddr::V6(v6) => {
            // Unwrap IPv4-mapped/compatible so ::ffff:127.0.0.1 is judged as
            // the IPv4 loopback it is.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_non_public_addr(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                // Unique local fc00::/7
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Whether an address is loopback — the one non-public range a
/// user-directed fetch may legitimately target (a local lab the user
/// declared in scope). IPv4-mapped IPv6 forms are unwrapped so
/// `::ffff:127.0.0.1` is judged as the loopback it is.
fn is_loopback_addr(addr: std::net::IpAddr) -> bool {
    match addr {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback(),
            None => v6.is_loopback(),
        },
    }
}

/// Check if a hostname resolves to a private/internal IP range.
/// Used for SSRF protection to prevent fetching internal network resources.
#[cfg(test)]
fn is_private_ip(host: &str) -> bool {
    match parse_ip_literal(host) {
        Some(addr) => is_non_public_addr(addr),
        // Not an IP literal: a real hostname. Whether it is dangerous depends
        // on what it resolves to, which the caller checks separately.
        None => false,
    }
}

/// Resolve a hostname to every address the system would connect to.
///
/// Resolution failure is an error: the caller cannot safely establish that a
/// hostname avoids private addresses when it has no complete DNS answer. The
/// async caller runs this on `tokio::spawn_blocking` because the resolver blocks.
fn resolve_all_sync(host: &str) -> Result<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;
    let host = host.trim();
    if host.is_empty() {
        anyhow::bail!("Blocked: URL has an empty host; DNS safety cannot be established.");
    }
    match (host, 0u16).to_socket_addrs() {
        Ok(iter) => {
            let addrs: Vec<std::net::IpAddr> = iter.map(|a| a.ip()).collect();
            if addrs.is_empty() {
                anyhow::bail!(
                    "Could not resolve `{host}` to verify it is not an internal address."
                );
            }
            Ok(addrs)
        }
        Err(error) => Err(error).with_context(|| {
            format!("Could not resolve `{host}` to verify it is not an internal address")
        }),
    }
}

/// Remaining slice of the single total deadline for one webfetch call.
///
/// The timeout the caller asked for bounds the *whole* call -- DNS, every
/// redirect hop, the User-Agent ladder, transport retries, and the body
/// read -- not each hop separately. Previously each of up to 6 hops (and
/// each UA attempt, and each transport retry) got a fresh full timeout,
/// so a nominal 30s budget could multiply several times over.
fn deadline_exceeded(timeout_secs: u64) -> anyhow::Error {
    anyhow::anyhow!(
        "webfetch total deadline of {timeout_secs}s exceeded; \
         the budget covers DNS, all redirect hops, retries, and the body read. \
         Retry with a larger timeout or fetch the final URL directly."
    )
}

fn remaining_budget(deadline: Instant, timeout_secs: u64) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| deadline_exceeded(timeout_secs))
}

async fn resolve_all(
    host: &str,
    deadline: Option<(Instant, u64)>,
) -> Result<Vec<std::net::IpAddr>> {
    let host = host.trim().to_string();
    if host.is_empty() {
        anyhow::bail!("Blocked: URL has an empty host; DNS safety cannot be established.");
    }
    static DNS_SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    // Queue for a DNS slot instead of failing fast: try_acquire made
    // a 16-wide parallel webfetch run deterministically error ~half
    // its calls. Waiting is bounded by the caller's deadline (or the
    // DNS safety timeout when there is none), so queueing cannot hang
    // a call past its budget.
    let dns_timeout = match deadline {
        Some((deadline, timeout_secs)) => {
            DNS_SAFETY_TIMEOUT.min(remaining_budget(deadline, timeout_secs)?)
        }
        None => DNS_SAFETY_TIMEOUT,
    };
    let queue_started = Instant::now();
    let permit = tokio::time::timeout(
        dns_timeout,
        DNS_SLOTS
            .get_or_init(|| {
                std::sync::Arc::new(tokio::sync::Semaphore::new(
                    MAX_CONCURRENT_DNS_SAFETY_CHECKS,
                ))
            })
            .clone()
            .acquire_owned(),
    )
    .await
    .context("DNS safety checks are at capacity; retry shortly")?
    .context("DNS safety semaphore closed")?;
    // Queue wait and resolution share the one DNS budget.
    let dns_timeout = dns_timeout
        .checked_sub(queue_started.elapsed())
        .filter(|remaining| !remaining.is_zero())
        .context("DNS safety check timed out")?;
    tokio::time::timeout(
        dns_timeout,
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            resolve_all_sync(&host)
        }),
    )
    .await
    .context("DNS safety check timed out")?
    .context("DNS safety check worker failed")?
}

/// Markers that identify a specific vendor's anti-bot interstitial.
///
/// These used to be substring tests run against a `to_ascii_lowercase()` copy
/// of the whole body — a full extra allocation and pass over up to 5 MB per
/// fetch, five times over. `(?i)` literals compile once and use the regex
/// crate's SIMD literal search, which short-circuits at the first hit and never
/// copies the haystack.
const CLOUDFLARE_MARKERS: &[&str] = &[
    "cf-browser-verification",
    "cf_chl_opt",
    "__cf_chl_",
    "cdn-cgi/challenge-platform",
    "checking your browser",
    "enable javascript and cookies",
    "cf-mitigated",
];

const PERIMETERX_MARKERS: &[&str] = &[
    "px-captcha",
    "please verify you are human",
    "perimeterx",
    "px-cdn",
];

/// How many bytes of a response are scanned for challenge markers.
///
/// A challenge page announces itself in its `<title>`, its first inline
/// script, and a marker comment — all within the first few KB. Sampling the
/// head instead of the whole body keeps the anti-bot check off the critical
/// path for the 5 MB pages where it can never fire anyway.
const ANTIBOT_SCAN_BYTES: usize = 16 * 1024;

fn marker_regexes(
    cell: &'static std::sync::OnceLock<Vec<regex::Regex>>,
    markers: &[&str],
) -> &'static [regex::Regex] {
    cell.get_or_init(|| {
        markers
            .iter()
            .filter_map(|marker| match regex::Regex::new(&format!("(?i){marker}")) {
                Ok(re) => Some(re),
                Err(err) => {
                    crate::logging::warn(&format!(
                        "webfetch: failed to compile anti-bot marker `{marker}`: {err}"
                    ));
                    None
                }
            })
            .collect()
    })
}

fn cloudflare_markers() -> &'static [regex::Regex] {
    static CELL: std::sync::OnceLock<Vec<regex::Regex>> = std::sync::OnceLock::new();
    marker_regexes(&CELL, CLOUDFLARE_MARKERS)
}

fn perimeterx_markers() -> &'static [regex::Regex] {
    static CELL: std::sync::OnceLock<Vec<regex::Regex>> = std::sync::OnceLock::new();
    marker_regexes(&CELL, PERIMETERX_MARKERS)
}

/// Normalize a model-supplied target into an absolute `http(s)` URL.
///
/// The old check was `starts_with("http://") || starts_with("https://")` on the
/// raw string, which rejected three spellings that are perfectly valid and
/// that models emit routinely:
/// * surrounding whitespace — `" https://x.com "` is not a URL the transport
///   can use, but the intent is unambiguous;
/// * an upper- or mixed-case scheme — `HTTP://` and `Https://` are the same
///   scheme per RFC 3986, and several providers echo the scheme back verbatim;
/// * a scheme-less host — `example.com/api` and `example.com:8443/health` are
///   what a model writes when it is transcribing a target it just read off a
///   page, and failing those wasted a turn on a trivially repairable call.
fn normalize_target_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow::anyhow!(
            "URL must not be empty. Send {{\"url\": \"https://example.com\"}}."
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if lower.starts_with("//") {
        return Ok(format!("https:{trimmed}"));
    }
    // Scheme-less authority, which is a host (and optional port), then a path.
    // Requiring a dot *or* a port with a purely numeric port is what keeps
    // `example.com:8443/x` working while `data:text/html,x` — whose colon is
    // followed by non-numeric text — is recognized as a bogus scheme below.
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
    let is_host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            host.contains('.') && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
        }
        None => authority.contains('.'),
    };
    if is_host {
        return Ok(format!("https://{trimmed}"));
    }

    // Not a host. If the text still opens with something scheme-shaped, say so
    // precisely rather than letting it fall through to the generic complaint.
    if let Some(idx) = trimmed.find(':') {
        let scheme = &lower[..idx];
        let looks_like_scheme = !scheme.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if looks_like_scheme {
            return Err(anyhow::anyhow!(
                "URL scheme `{scheme}:` is not supported. Use http:// or https://."
            ));
        }
    }
    Err(anyhow::anyhow!(
        "URL must start with http:// or https:// (got `{trimmed}`). \
         Send {{\"url\": \"https://example.com\"}}."
    ))
}

/// Parse `raw_url` and apply every SSRF check that does not need DNS:
/// scheme, localhost/internal names, cloud metadata names, and IP literals
/// in any spelling. Returns the lower-cased host on success.
///
/// `allow_loopback` is the narrow user-directed exception: when the
/// user has explicitly declared a loopback target in scope (a local
/// lab), loopback names and literals pass. Everything else non-public
/// — RFC 1918, link-local, CGNAT, metadata names and addresses, the
/// unspecified address — stays blocked either way, and with
/// `allow_loopback` false the behaviour is exactly the historical
/// fail-closed guard.
fn checked_url_host(raw_url: &str) -> Result<String> {
    checked_url_host_with_policy(raw_url, false)
}

fn checked_url_host_with_policy(raw_url: &str, allow_loopback: bool) -> Result<String> {
    let parsed = url::Url::parse(raw_url).map_err(|e| {
        anyhow::anyhow!(
            "could not parse URL `{raw_url}`: {e}. Send a full URL including the scheme."
        )
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(anyhow::anyhow!(
            "Blocked: URL scheme `{scheme}://` is not allowed. Use http:// or https://."
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("Blocked: URL `{raw_url}` has no host."))?
        .to_ascii_lowercase();

    // Block localhost variants and cloud metadata endpoints by name.
    // With the user-directed exception, the loopback *names* pass; the
    // unspecified address (0.0.0.0) is not loopback and never does,
    // and neither do the .local/.internal suffixes.
    let loopback_name = host == "localhost" || host == "::1" || host == "[::1]";
    if host == "0.0.0.0"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || (loopback_name && !allow_loopback)
    {
        return Err(anyhow::anyhow!(
            "Blocked: URL targets localhost/internal host ({host}). Refusing SSRF request."
        ));
    }
    if host == "169.254.169.254"
        || host == "100.100.100.200"
        || host == "fd00:ec2::254"
        || host == "metadata.google.internal"
        || host == "metadata.goog"
    {
        return Err(anyhow::anyhow!(
            "Blocked: URL targets cloud metadata endpoint ({host}). Refusing SSRF request."
        ));
    }
    if let Some(addr) = parse_ip_literal(&host)
        && is_non_public_addr(addr)
    {
        // The user-directed exception covers a loopback *literal* too
        // (http://127.0.0.1:3000/ is how a local lab is addressed);
        // every other non-public literal stays blocked.
        let loopback_literal = is_loopback_addr(addr);
        if !(allow_loopback && loopback_literal) {
            return Err(anyhow::anyhow!(
                "Blocked: URL targets private network address ({host}). Refusing SSRF request."
            ));
        }
    }
    Ok(host)
}

fn check_resolved_addrs(host: &str, addrs: &[std::net::IpAddr]) -> Result<()> {
    check_resolved_addrs_with_policy(host, addrs, false)
}

fn check_resolved_addrs_with_policy(
    host: &str,
    addrs: &[std::net::IpAddr],
    allow_loopback: bool,
) -> Result<()> {
    for addr in addrs {
        if allow_loopback && is_loopback_addr(*addr) {
            continue;
        }
        if is_non_public_addr(*addr) {
            return Err(anyhow::anyhow!(
                "Blocked: `{host}` resolves to {addr}, an internal/private address. \
                 Refusing SSRF request."
            ));
        }
    }
    Ok(())
}

/// Refuse a target that points at loopback, RFC 1918 space, link-local, or a
/// cloud metadata endpoint — as a literal *or* as whatever the name resolves to.
///
/// Production requests use [`guarded_client_for_target`], which applies the
/// same policy and pins the transport to checked addresses. This fixed-false
/// variant remains for the SSRF regression tests below.
/// The expectation is conditional on `not(test)`: the plain lib build sees it as
/// dead code under `-D warnings`, while the `--all-targets` build uses it and an
/// unconditional `expect` would itself warn as unfulfilled.
#[cfg_attr(not(test), expect(dead_code))]
async fn guard_target(raw_url: &str) -> Result<String> {
    guard_target_with_policy(raw_url, false).await
}

/// The guard with the user-directed loopback exception. `allow_loopback`
/// must come from the session's declared scope
/// (`super::scope::is_user_directed`), never from the fetch input: a
/// model-supplied flag would let the tool declare its own targets
/// user-directed, which is the SSRF the guard exists to stop. Even
/// with the exception, only loopback passes — a name that resolves to
/// a mix of loopback and private addresses is refused, and every
/// non-loopback non-public range stays blocked.
pub(crate) async fn guard_target_with_policy(
    raw_url: &str,
    allow_loopback: bool,
) -> Result<String> {
    let host = checked_url_host_with_policy(raw_url, allow_loopback)?;

    // Resolve the name and check every address it maps to. The literal check
    // above cannot see `internal.corp.example` or `127.0.0.1.nip.io`, both of
    // which resolve to loopback and both of which the resolver connects to
    // without complaint. Checking the *string* only was the gap that made the
    // guard decorative.
    if parse_ip_literal(&host).is_none() {
        let addrs = resolve_all(&host, None).await?;
        check_resolved_addrs_with_policy(&host, &addrs, allow_loopback)?;
    }
    Ok(raw_url.to_string())
}

/// Synchronous form of [`guard_target`] for callers that are not on an async
/// runtime (the TUI's curl-based image download). Resolution runs inline;
/// those callers already block on a subprocess, so the extra resolver call
/// does not change their blocking profile. Resolution failures are refused
/// because an unresolved hostname cannot be checked for internal addresses.
pub(crate) fn guard_target_blocking(raw_url: &str) -> Result<String> {
    let host = checked_url_host(raw_url)?;
    if parse_ip_literal(&host).is_none() {
        let addrs = resolve_all_sync(&host)?;
        check_resolved_addrs(&host, &addrs)?;
    }
    Ok(raw_url.to_string())
}

/// Whether a status code carries a `Location` we should chase.
fn is_redirect_status(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::MOVED_PERMANENTLY
            | reqwest::StatusCode::FOUND
            | reqwest::StatusCode::SEE_OTHER
            | reqwest::StatusCode::TEMPORARY_REDIRECT
            | reqwest::StatusCode::PERMANENT_REDIRECT
    )
}

/// Whether a redirect forces the follow-up request to become a bodyless GET.
///
/// 303 always does. 301/302 do for `POST`, matching every browser and HTTP
/// library, so a form POST that redirects to a confirmation page does not get
/// replayed as a POST to the confirmation URL. 307/308 preserve the method by
/// specification and are left alone.
fn redirect_downgrades_to_get(status: reqwest::StatusCode, method: &str) -> bool {
    if status == reqwest::StatusCode::SEE_OTHER {
        return true;
    }
    if matches!(
        status,
        reqwest::StatusCode::MOVED_PERMANENTLY | reqwest::StatusCode::FOUND
    ) {
        return method == "POST";
    }
    false
}

fn same_origin(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (url::Url::parse(left), url::Url::parse(right)) else {
        return false;
    };
    left.scheme() == right.scheme()
        && left
            .host_str()
            .zip(right.host_str())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        && left.port_or_known_default() == right.port_or_known_default()
}

fn strip_cross_origin_credentials(params: &mut WebFetchInput) {
    if let Some(headers) = params.headers.as_mut() {
        headers.retain(|name, _| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "accept" | "accept-language" | "cache-control" | "content-type"
            )
        });
    }
}

/// Returns `true` when `body` looks like an anti-bot challenge page rather
/// than real content.
///
/// Two of the previous triggers were broad enough to misfire on real content,
/// which cost a wasted request per false positive on every article page:
/// * `"just a moment"` appears in ordinary prose ("just a moment, and the page
///   loaded"), so it is no longer a trigger on its own.
/// * `"ray id"` is a generic phrase and is now only honoured alongside a
///   Cloudflare marker, or a `cf-ray` / `cf-mitigated` response header.
///
/// A genuine denial/captcha page is still caught by the minimal-content
/// heuristic, which requires both a small body and very little visible text —
/// the profile of an interstitial and not of an article.
///
/// The whole check additionally requires the payload to be a document that
/// could be an interstitial: an HTML-ish content type, or no content type
/// with markup present. It used to key on the string `"access denied"` in
/// any short body, which a target's own API response trips:
/// `{"code":"access_denied"}` is a nine-word JSON document from a working
/// endpoint, and matching it sent the fetch into the fallback-User-Agent
/// ladder and stamped the result "retrieved after anti-bot challenge". The
/// vendor-marker branch had the same hole: a JSON or plain-text payload
/// quoting a marker string is content, not a challenge. A challenge page
/// is markup; a JSON body never is.
fn detect_anti_bot_page(body: &str, content_type: Option<&str>) -> Option<&'static str> {
    let head = match body.get(..ANTIBOT_SCAN_BYTES) {
        Some(head) if body.len() > ANTIBOT_SCAN_BYTES => head,
        _ => body,
    };
    // A cut mid-UTF-8 sequence would make `is_match` bail on invalid UTF-8;
    // the markers are ASCII, so backing off to the last char boundary is safe.
    let head = match head.char_indices().last() {
        Some((idx, c)) if c.len_utf8() > 1 => &head[..idx],
        _ => head,
    };

    let low = head.to_ascii_lowercase();
    if !anti_bot_document_gate(&low, content_type) {
        return None;
    }

    if cloudflare_markers()
        .iter()
        .chain(perimeterx_markers().iter())
        .any(|re| re.is_match(head))
    {
        return Some("bot-protection challenge");
    }

    // Generic "access denied" or captcha pages with minimal real content.
    // The gate above has already established markup/HTML, so a short API
    // error cannot be read as one.
    if (low.contains("access denied") || low.contains("captcha"))
        && body.len() < 50_000
        && body.split_whitespace().count() < 200
    {
        return Some("generic captcha/denial page");
    }
    None
}

/// Whether a response could be an HTML interstitial document.
///
/// An HTML-ish content type passes outright. A present non-HTML type
/// (JSON, plain text, …) never does, however the body quotes a marker.
/// With no content type at all, the scanned head itself must carry
/// markup. `head_lower` is the caller's lowercased scan head.
fn anti_bot_document_gate(head_lower: &str, content_type: Option<&str>) -> bool {
    match content_type.map(str::trim) {
        Some(value) if !value.is_empty() => {
            let media_type = value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            matches!(media_type.as_str(), "text/html" | "application/xhtml+xml")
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
        .any(|marker| head_lower.contains(marker)),
    }
}

/// The challenge verdict for one response, honouring `allow_challenge`:
/// when the caller set it, detection is skipped entirely and the response
/// stands as-is — no verdict, and therefore no fallback-User-Agent retry.
fn anti_bot_challenge(
    allow_challenge: bool,
    header_reason: Option<&'static str>,
    body: &str,
    content_type: &str,
) -> Option<&'static str> {
    if allow_challenge {
        return None;
    }
    header_reason.or_else(|| detect_anti_bot_page(body, Some(content_type)))
}

/// Header-only challenge signal, so an interstitial is recognised before the
/// body is downloaded rather than after.
fn detect_anti_bot_headers(headers: &reqwest::header::HeaderMap) -> Option<&'static str> {
    let server_is_cloudflare = headers
        .get(reqwest::header::SERVER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("cloudflare"));
    // Only the challenge value marks a mitigation; the header's mere
    // presence (or any other value) rides on ordinary responses too.
    if headers
        .get("cf-mitigated")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("challenge"))
    {
        return Some("Cloudflare challenge");
    }
    if headers.contains_key("cf-chl-bypass")
        || (server_is_cloudflare
            && headers.contains_key("cf-ray")
            && headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("text/html"))
            && headers
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.parse::<u64>().is_ok_and(|n| n < 50_000)))
    {
        return Some("Cloudflare challenge");
    }
    if headers.get("px-request-id").is_some() {
        return Some("PerimeterX challenge");
    }
    None
}

pub struct WebFetchTool;

/// Build a client pinned to the exact DNS answers that passed the SSRF check.
/// The hostname remains in the request URL for TLS SNI and the Host header;
/// reqwest is prevented from resolving it again to a different address.
pub(crate) async fn guarded_client_for_target(
    raw_url: &str,
    allow_loopback: bool,
) -> Result<reqwest::Client> {
    guarded_client_for_target_deadline(raw_url, allow_loopback, None).await
}

/// How long a pinned client (and its checked DNS answers) may be reused.
///
/// Reuse is what lets redirect hops to the same host -- and repeat fetches
/// -- share the connection pool instead of rebuilding a client and
/// re-resolving per hop. The pinned answers were SSRF-checked when the
/// client was built and are re-checked on every reuse; pinning also means
/// a later DNS change cannot redirect the connection to an unchecked
/// address (the worst case is a stale-but-public IP for the TTL). The
/// loopback allowance is part of the cache key, so a client built under
/// the user-directed loopback exception is never reused without it.
///
/// 120s / 128 hosts, not 30s / 32: agent cadence between fetches of
/// the same host routinely exceeds 30s (model generation in between),
/// and a breadth run touches more than 32 hosts, so the old bounds
/// evicted/expired most entries before reuse and paid a fresh DNS
/// resolution + client build per fetch. The stale-answer exposure is
/// unchanged in kind — pinned answers are re-checked against policy
/// on every reuse, and pinning can only ever reach an address that
/// passed the SSRF check — only the window grows, still hard-bounded
/// by both constants (oldest evicted past the limit).
const PINNED_CLIENT_TTL: Duration = Duration::from_secs(120);
const PINNED_CLIENT_LIMIT: usize = 128;

struct PinnedClient {
    client: reqwest::Client,
    addrs: Vec<std::net::IpAddr>,
    inserted: Instant,
}

fn pinned_client_fresh(inserted: Instant, now: Instant) -> bool {
    now.duration_since(inserted) < PINNED_CLIENT_TTL
}

fn pinned_clients()
-> &'static std::sync::Mutex<std::collections::HashMap<(String, bool), PinnedClient>> {
    static CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<(String, bool), PinnedClient>>,
    > = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    &CACHE
}

pub(crate) async fn guarded_client_for_target_deadline(
    raw_url: &str,
    allow_loopback: bool,
    deadline: Option<(Instant, u64)>,
) -> Result<reqwest::Client> {
    // The full URL/host guard runs on every call, cache hit or not: scope
    // and SSRF policy are per-hop decisions, never inherited from a
    // previous fetch of the same host.
    let host = checked_url_host_with_policy(raw_url, allow_loopback)?;
    let key = (host.clone(), allow_loopback);
    if let Ok(cache) = pinned_clients().lock()
        && let Some(entry) = cache.get(&key)
        && pinned_client_fresh(entry.inserted, Instant::now())
    {
        // Re-check the pinned answers under today's policy before reuse.
        check_resolved_addrs_with_policy(&host, &entry.addrs, allow_loopback)?;
        return Ok(entry.client.clone());
    }

    let addrs = if let Some(literal) = parse_ip_literal(&host) {
        vec![literal]
    } else {
        resolve_all(&host, deadline).await?
    };
    check_resolved_addrs_with_policy(&host, &addrs, allow_loopback)?;
    let socket_addrs: Vec<std::net::SocketAddr> = addrs
        .iter()
        .map(|addr| std::net::SocketAddr::new(*addr, 0))
        .collect();
    let mut builder = reqwest::Client::builder()
        .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
        // A proxy would resolve the request host itself and bypass the pinned
        // address that passed the SSRF check.
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .http2_keep_alive_interval(Some(Duration::from_secs(25)))
        .http2_keep_alive_timeout(Duration::from_secs(20))
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(4);
    if parse_ip_literal(&host).is_none() {
        builder = builder.resolve_to_addrs(&host, &socket_addrs);
    }
    let client = builder
        .build()
        .context("webfetch could not initialize its redirect-safe HTTP client")?;

    if let Ok(mut cache) = pinned_clients().lock() {
        let now = Instant::now();
        cache.retain(|_, entry| pinned_client_fresh(entry.inserted, now));
        if !cache.contains_key(&key)
            && cache.len() >= PINNED_CLIENT_LIMIT
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.inserted)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            key,
            PinnedClient {
                client: client.clone(),
                addrs,
                inserted: now,
            },
        );
    }
    Ok(client)
}

impl WebFetchTool {
    pub fn new() -> Self {
        Self
    }
}

/// Everything except the URL, which is recovered separately by
/// [`super::coerce_url_arg`] before this is built.
#[derive(Default)]
struct WebFetchInput {
    format: Option<String>,
    timeout: Option<u64>,
    method: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    body: Option<String>,
    /// Restrict extraction to the first element matching this simple CSS
    /// selector (`main`, `#content`, `article.body`). Scoping to the content
    /// region is what keeps a 5 MB application shell from consuming the whole
    /// context budget for the 400 words it actually contains.
    selector: Option<String>,
    /// Skip anti-bot detection and the fallback-User-Agent retry ladder
    /// entirely; the first response stands as-is. Parity with httpflow's
    /// `allow_challenge`, for endpoints known to quote challenge markers
    /// or to be the challenge page under study.
    allow_challenge: bool,
}

struct RequestOptions<'a> {
    method: &'a str,
    drop_body: bool,
    user_agent: &'a str,
    /// Remaining slice of the call's single total deadline.
    timeout: Duration,
}

impl WebFetchInput {
    /// Read the optional fields out of the call payload without ever failing.
    ///
    /// This replaced `serde_json::from_value::<WebFetchInput>`, which rejected
    /// the entire call over one mistyped optional field — `"timeout": "30"`
    /// instead of `30`, or a header value sent as a number. Both are
    /// repairable typos, and the fetch they were blocking would have succeeded.
    /// The URL is still mandatory, and is checked separately.
    fn from_value(input: &Value) -> Self {
        let map = input.as_object();
        let get = |key: &str| map.and_then(|m| m.get(key));
        // Accept `"30"` as well as `30`: providers that coerce tool arguments
        // to strings are common enough that rejecting them was costing turns.
        let timeout = get("timeout").and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        });
        Self {
            format: get("format")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            timeout,
            method: get("method")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_uppercase),
            // Header values are stringified rather than dropped: a model that
            // sends `{"x-port": 8080}` means the same thing as
            // `{"x-port": "8080"}`, and silently discarding the header is a
            // worse failure than sending it.
            headers: get("headers").and_then(Value::as_object).map(|headers| {
                headers
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        };
                        (key.clone(), value)
                    })
                    .collect()
            }),
            body: get("body").and_then(Value::as_str).map(String::from),
            selector: get("selector")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            // Accept `"true"` as well as `true`, like `timeout` above:
            // string-coerced tool arguments are common enough that dropping
            // the flag would silently re-enable the retry ladder.
            allow_challenge: match get("allow_challenge") {
                Some(Value::Bool(value)) => *value,
                Some(Value::String(text)) => {
                    matches!(text.trim().to_ascii_lowercase().as_str(), "true" | "1")
                }
                _ => false,
            },
        }
    }
}

/// What one URL produced: either a page to render, or a hop to follow.
enum Attempt {
    Done(FetchedPage),
    Redirect {
        status: reqwest::StatusCode,
        location: String,
    },
}

struct FetchedPage {
    url: String,
    /// The HTTP status the server answered with. A status is a
    /// completed fetch, not a tool failure: 404 means "this path does
    /// not exist", which is information the caller acts on. Only
    /// transport failures (DNS, connect, TLS, timeout) are errors.
    status: u16,
    body: String,
    content_type: String,
    resp_headers: HashMap<String, String>,
    /// Bytes discarded because the body exceeded [`MAX_SIZE`].
    byte_truncated: bool,
    /// Whether a fallback browser User-Agent was needed to get here.
    fallback_ua: bool,
    /// How many redirects were followed to reach this page.
    hops: usize,
}

fn reject_tls_verification_bypass(input: &Value) -> Result<()> {
    if input.get("insecure").and_then(Value::as_bool) == Some(true) {
        anyhow::bail!(
            "webfetch does not permit disabling TLS certificate verification. Use a hostname that matches the certificate or fix the certificate/trust chain."
        );
    }
    Ok(())
}

fn transport_error(error: anyhow::Error) -> anyhow::Error {
    let detail = format!("{error:#}");
    let lower = detail.to_ascii_lowercase();
    let certificate = [
        "invalid peer certificate",
        "certificate verify",
        "certificate verification",
        "invalid certificate",
        "certnotvalidforname",
        "wrong_principal",
        "unknownissuer",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    if certificate {
        anyhow::anyhow!(
            "webfetch TLS certificate verification failed: {detail}. This is not proof that the site is unreachable. Use its certificate-matching hostname or fix the certificate/trust chain. TLS certificate verification cannot be disabled by webfetch."
        )
    } else {
        anyhow::anyhow!(
            "webfetch transport request failed: {detail}. A transport failure does not establish that the page is absent or the site is unreachable."
        )
    }
}

/// Methods the schema advertises, plus `HEAD` for callers that only want
/// response metadata.
const ALLOWED_METHODS: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD"];

/// Per-session cache of plain-GET URLs that already returned HTTP 404
/// in this run, keyed by (session id, URL). The webfetch tool is a
/// unit struct with no instance state, so the cache lives in a
/// process-wide map scoped by session; it dies with the process,
/// which is exactly the run boundary the dedup is meant to cover.
/// (The provider-layer request dedup only coalesces concurrent
/// identical requests — it does not remember sequential repeats.)
static DEAD_GET_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), u16>>,
> = std::sync::OnceLock::new();

fn dead_get_status(session_id: &str, url: &str) -> Option<u16> {
    let cache = DEAD_GET_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let guard = cache.lock().ok()?;
    guard
        .get(&(session_id.to_string(), url.to_string()))
        .copied()
}

fn remember_dead_get(session_id: &str, url: &str) {
    let cache = DEAD_GET_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 1024 {
            guard.clear();
        }
        guard.insert((session_id.to_string(), url.to_string()), 404);
    }
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "webfetch"
    }

    fn description(&self) -> &str {
        "Fetch a URL as text, Markdown or HTML. Supports HTTP methods, custom headers \
         (including cookies/auth) and request bodies for pages, APIs and authorized testing. \
         TLS certificate verification is always enabled. Escape hatches: format='html' returns \
         the raw body untouched (text/markdown strip script/style — a marker reflected inside \
         a script block reads as absent unless format='html'); `allow_challenge:true` skips \
         anti-bot challenge detection and the fallback User-Agent retry ladder, returning the \
         first response as-is. Partial results are returned, not errored: any HTTP status \
         (404/403/500) comes back with its body, and an oversized or interrupted body is cut \
         short with an explicit truncation notice (absence past the cut is unknown, not a \
         negative)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "URL."
                },
                "method": {
                    "type": "string",
                    "enum": ALLOWED_METHODS,
                    "description": "HTTP method. Default: GET."
                },
                "headers": {
                    "type": "object",
                    "description": "Custom HTTP headers as key-value pairs. Use for cookies, auth tokens, content-type, etc."
                },
                "body": {
                    "type": "string",
                    "description": "Request body for POST/PUT/PATCH."
                },
                "format": {
                    "type": "string",
                    "enum": ["text", "markdown", "html"],
                    "description": "Output format. html returns the raw body untouched (the raw escape hatch); text/markdown extract readable content and strip script/style blocks."
                },
                "selector": {
                    "type": "string",
                    "description": "Optional simple CSS selector (tag, #id, .class, or tag.class). When set, only the first matching element's content is extracted, so a large application shell can be reduced to its content region."
                },
                "allow_challenge": {
                    "type": "boolean",
                    "description": "Skip anti-bot challenge detection and the fallback User-Agent retry ladder; the first response is returned as-is. Use for endpoints known to quote challenge markers, or when the challenge page itself is the evidence."
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout in seconds."
                }
            }
        })
    }

    fn execution_class(&self, input: &Value) -> super::ToolExecutionClass {
        let method = input
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase();
        if method == "GET" {
            super::ToolExecutionClass::ReadOnly
        } else {
            super::ToolExecutionClass::ExternalEffect
        }
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Reject the legacy opt-out explicitly; never let model-provided input
        // disable verification for a request or any redirect hop.
        reject_tls_verification_bypass(&input)?;
        // Recover the target before anything else. The previous strict
        // `from_value::<WebFetchInput>` reported a bare serde "missing field
        // `url`" for every shape a model actually emits — an alias key
        // (`uri`, `target`, `href`), a bare URL string where an object was
        // expected, or a payload truncated by the provider's streaming
        // decoder. Each of those is a typo, not a user error, and each one
        // burned a whole turn.
        let requested = super::coerce_url_arg(&input, "webfetch")?;
        let mut params = WebFetchInput::from_value(&input);
        let normalized = normalize_target_url(&requested)?;
        // A loopback target the user explicitly declared in scope (their
        // own local lab) is in-scope, not SSRF: permit loopback for it.
        // The allowance comes from the session's user-declared scope —
        // never from the tool input — and every other non-public range
        // stays refused (see `guard_target_with_policy`).
        let allow_loopback = super::scope::is_user_directed(&ctx.session_id, &normalized);
        // Validate URL syntax before cache lookup. DNS safety and pinning happen
        // together when the per-target client is built immediately before send.
        checked_url_host_with_policy(&normalized, allow_loopback)?;
        let start_url = normalized;

        // `0` means "unset", not "expire immediately": `Some(0).min(MAX)`
        // yields a zero Duration and every request fails at once.
        let timeout = match params.timeout {
            Some(0) | None => DEFAULT_TIMEOUT,
            Some(n) => n.min(MAX_TIMEOUT),
        };
        let format = params
            .format
            .clone()
            .unwrap_or_else(|| "markdown".to_string());
        let requested_method = params
            .method
            .as_deref()
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase();
        let method = match requested_method.as_str() {
            m if ALLOWED_METHODS.contains(&m) => m.to_string(),
            other => {
                return Err(anyhow::anyhow!(
                    "unsupported HTTP method `{other}`. Use one of: {}.",
                    ALLOWED_METHODS.join(", ")
                ));
            }
        };
        let mut method = method;
        // A 301/302/303 downgrades the follow-up to a bodyless GET; tracked so
        // the redirect loop can apply it.
        let mut drop_body = false;

        // A plain GET that already returned 404 in this session is
        // answered from the run cache instead of re-fetched: the same
        // dead URL was fetched repeatedly in real hunts, burning turns
        // on a settled fact. Authenticated or body-carrying requests
        // are never cached — their answers can differ per caller.
        let cacheable_get = method == "GET"
            && params.body.is_none()
            && params.headers.as_ref().is_none_or(|h| h.is_empty());
        if cacheable_get && let Some(status) = dead_get_status(&ctx.session_id, &start_url) {
            return Ok(ToolOutput::new(format!(
                "{start_url} already returned HTTP {status} earlier in this session; \
                 answered from the run cache instead of re-fetching. Treat the path as \
                 absent unless you have new evidence it now exists."
            ))
            .with_metadata(json!({
                "url": start_url,
                "status": status,
                "cached": true,
                "tls_verification_disabled": false,
            })));
        }

        // One deadline for the whole call: DNS, every redirect hop, the
        // User-Agent ladder, transport retries, and body reads all draw
        // from this budget instead of each getting a fresh `timeout`.
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut current_url = start_url.clone();
        // Counted here rather than inside `attempt`, which knows nothing of the hops
        // that preceded it. The count is reported to the model, so it has to be the
        // real number: it was hard-coded to 0, so every redirected fetch reported
        // "followed 0 redirect(s)" while having followed several.
        let mut hops_followed = 0usize;
        let mut current_allow_loopback = allow_loopback;
        for hop in 0..=MAX_REDIRECTS {
            match self
                .attempt(
                    &current_url,
                    &params,
                    &method,
                    drop_body,
                    deadline,
                    timeout,
                    hops_followed,
                    current_allow_loopback,
                )
                .await?
            {
                Attempt::Done(page) => {
                    if cacheable_get && page.status == 404 {
                        remember_dead_get(&ctx.session_id, &start_url);
                    }
                    return Ok(ToolOutput::new(render_page_with_selector(
                        &page,
                        &format,
                        &start_url,
                        params.selector.as_deref(),
                    ))
                    .with_metadata(json!({
                        "url": page.url,
                        "status": page.status,
                        "redirects": page.hops,
                        "tls_verification_disabled": false,
                    })));
                }
                Attempt::Redirect { status, location } => {
                    if hop == MAX_REDIRECTS {
                        return Err(anyhow::anyhow!(
                            "Too many redirects (>{MAX_REDIRECTS}) starting at {start_url}; the last \
                             hop pointed at {location}. Fetch the final URL directly."
                        ));
                    }
                    let next = url::Url::parse(&current_url)
                        .ok()
                        .and_then(|base| base.join(&location).ok())
                        .map(|u| u.to_string())
                        .unwrap_or(location.clone());
                    let crosses_origin = !same_origin(&current_url, &next);
                    let drops_body = redirect_downgrades_to_get(status, &method);
                    if crosses_origin && !drops_body && !drop_body && params.body.is_some() {
                        anyhow::bail!(
                            "Refusing cross-origin redirect from {current_url} to {next}: this status preserves the request body. Fetch the destination directly if that transfer is intended."
                        );
                    }
                    if crosses_origin {
                        strip_cross_origin_credentials(&mut params);
                    }
                    // Re-run the full guard on every hop. This is the check the
                    // transport's own redirect handling used to skip. The
                    // loopback allowance is re-derived for the hop's own URL:
                    // a redirect away from the user-directed target does not
                    // inherit it.
                    let hop_allow_loopback = super::scope::is_user_directed(&ctx.session_id, &next);
                    checked_url_host_with_policy(&next, hop_allow_loopback)?;
                    current_url = next;
                    // SSRF-clean is not in-scope. A hop out to another origin is
                    // the cheapest way for an allowed request to leave the
                    // engagement, so it is re-checked against the session policy.
                    super::scope::check_redirect(
                        &ctx.session_id,
                        "webfetch",
                        &start_url,
                        &current_url,
                    )
                    .map_err(anyhow::Error::msg)?;
                    current_allow_loopback = hop_allow_loopback;
                    hops_followed += 1;
                    if drops_body {
                        method = "GET".to_string();
                        drop_body = true;
                    }
                }
            }
        }

        // Unreachable in practice: every iteration either returns or errors, and
        // the last iteration refuses to follow another hop. Spelled as an error
        // rather than `unreachable!()` so a mistake here cannot take the whole
        // session down over a fetch.
        Err(anyhow::anyhow!(
            "Too many redirects (>={MAX_REDIRECTS}) starting at {start_url}"
        ))
    }
}

/// One request against one URL, walking the User-Agent ladder until a response
/// is accepted or the ladder is exhausted.
impl WebFetchTool {
    #[allow(clippy::too_many_arguments)]
    async fn attempt(
        &self,
        url: &str,
        params: &WebFetchInput,
        method: &str,
        drop_body: bool,
        deadline: Instant,
        timeout_secs: u64,
        hops: usize,
        allow_loopback: bool,
    ) -> Result<Attempt> {
        let mut last_err: Option<anyhow::Error> = None;
        let client =
            guarded_client_for_target_deadline(url, allow_loopback, Some((deadline, timeout_secs)))
                .await?;

        for (attempt, &ua) in USER_AGENTS.iter().enumerate() {
            let custom_user_agent = params.headers.as_ref().and_then(|headers| {
                headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
                    .map(|(_, value)| value.clone())
            });
            let user_agent = custom_user_agent
                .unwrap_or_else(|| crate::alphacode_provider_core::with_alphacode_brand(ua));
            let remaining = remaining_budget(deadline, timeout_secs)?;
            let request = self
                .build_request(
                    &client,
                    url,
                    params,
                    RequestOptions {
                        method,
                        drop_body,
                        user_agent: &user_agent,
                        timeout: remaining,
                    },
                )
                .context("failed to build webfetch request")?;

            // The transport retry layer rebuilds the request and does not
            // carry the per-request timeout, and its backoff sleeps are
            // outside any request budget -- so the send phase (retries
            // included) is wrapped in the remaining total budget.
            let send = async {
                if attempt == 0 {
                    // First attempt uses the standard retry policy (handles transient HTTP errors).
                    crate::alphacode_provider_core::retry::send_webfetch_with_retry(
                        &client,
                        request,
                        &crate::alphacode_provider_core::retry::policy_with_tui_toast(
                            crate::alphacode_provider_core::retry::RetryPolicy::for_http_tools(),
                        ),
                    )
                    .await
                } else {
                    // Subsequent attempts (anti-bot fallback) are direct sends — the
                    // first attempt already exhausted transient retries.
                    client.execute(request).await.map_err(|e| e.into())
                }
            };
            let response = match tokio::time::timeout(remaining, send).await {
                Ok(response) => response,
                Err(_elapsed) => return Err(deadline_exceeded(timeout_secs)),
            };

            let response =
                match response {
                    Ok(r) => r,
                    Err(e) => {
                        let status = e.downcast_ref::<reqwest::StatusCode>().copied().or_else(|| {
                        e.downcast_ref::<crate::alphacode_provider_core::retry::RetryExhausted>()
                            .and_then(|error| error.last_status)
                            .and_then(|status| reqwest::StatusCode::from_u16(status).ok())
                    });
                        if let Some(status) = status {
                            // The server answered with an HTTP status;
                            // the retry layer consumed the response, so
                            // no body is available — but a status is a
                            // completed fetch, not a tool failure.
                            // Return it as a result; only transport
                            // failures (handled below) are errors.
                            return Ok(Attempt::Done(FetchedPage {
                                url: url.to_string(),
                                status: status.as_u16(),
                                body: format!(
                                    "The server answered HTTP {status}; the response body was \
                                     consumed by the transport retry layer and is not available."
                                ),
                                content_type: String::new(),
                                resp_headers: HashMap::new(),
                                byte_truncated: false,
                                fallback_ua: attempt > 0,
                                hops,
                            }));
                        }
                        // Changing User-Agent cannot repair a failed TLS handshake,
                        // DNS lookup, or proxy connection. The transport retry
                        // policy above already handled eligible transient errors.
                        return Err(transport_error(e));
                    }
                };

            let status = response.status();
            if is_redirect_status(status)
                && let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            {
                return Ok(Attempt::Redirect { status, location });
            }

            // Any HTTP status — 404, 403, 500 — is a completed fetch
            // with a negative or partial result, not a tool failure.
            // The body is read and returned with the status recorded
            // on the page; the anti-bot ladder below still gets its
            // chance to re-try a challenge response with another
            // User-Agent. Tool errors are reserved for transport
            // failures (DNS, connect, TLS, timeout).
            let headers = response.headers().clone();
            let content_type = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();

            // Capture key headers before consuming the response.
            let resp_headers: HashMap<String, String> = headers
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.as_str(),
                        "set-cookie"
                            | "location"
                            | "content-type"
                            | "x-frame-options"
                            | "content-security-policy"
                    )
                })
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();

            // An oversized declared length is a partial result, not a
            // tool failure: the streaming read below already caps at
            // MAX_SIZE and flags the cut, so the caller gets the head
            // of the body (often the whole evidence) with an explicit
            // truncation notice instead of an error and no body at all.

            // An interstitial can be recognised from its headers alone, before
            // the body is transferred. `allow_challenge` skips detection
            // entirely: the first response stands, no retry ladder.
            let header_reason = if params.allow_challenge {
                None
            } else {
                detect_anti_bot_headers(&headers)
            };
            let mut body_bytes = Vec::with_capacity(64 * 1024);
            let mut truncated = false;
            let mut stream_error: Option<String> = None;
            let mut stream = response.bytes_stream();
            loop {
                // The body read draws from the same total deadline; on
                // expiry the bytes already received are returned as a
                // partial result instead of being discarded.
                let Ok(remaining) = remaining_budget(deadline, timeout_secs) else {
                    stream_error = Some(format!(
                        "webfetch total deadline of {timeout_secs}s exceeded during body read"
                    ));
                    truncated = true;
                    break;
                };
                let next = match tokio::time::timeout(remaining, stream.next()).await {
                    Ok(next) => next,
                    Err(_elapsed) => {
                        stream_error = Some(format!(
                            "webfetch total deadline of {timeout_secs}s exceeded during body read"
                        ));
                        truncated = true;
                        break;
                    }
                };
                let Some(chunk) = next else {
                    break;
                };
                // A mid-body transport failure must not discard the
                // bytes already received: return them as a partial
                // result with the interruption named, exactly like
                // the size cap below.
                let chunk = match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        stream_error = Some(error.to_string());
                        truncated = true;
                        break;
                    }
                };
                let remaining = MAX_SIZE.saturating_sub(body_bytes.len());
                if chunk.len() > remaining {
                    body_bytes.extend_from_slice(&chunk[..remaining]);
                    truncated = true;
                    break;
                }
                body_bytes.extend_from_slice(&chunk);
            }

            let mut body = String::from_utf8_lossy(&body_bytes).into_owned();
            if let Some(error) = &stream_error {
                body.push_str(&format!(
                    "...\n\n(body interrupted after {} bytes: {error}; \
                     absence past this point is unknown, not a negative)",
                    body_bytes.len()
                ));
            } else if truncated {
                body.push_str(&format!(
                    "...\n\n(truncated, showing first {} bytes)",
                    MAX_SIZE
                ));
            }

            // Anti-bot detection: if the page looks like a challenge and we
            // have more User-Agents to try, retry silently.
            // `allow_challenge` skips this and the ladder with it.
            let challenge =
                anti_bot_challenge(params.allow_challenge, header_reason, &body, &content_type);
            if let Some(reason) = challenge
                && attempt + 1 < USER_AGENTS.len()
            {
                crate::logging::info(&format!(
                    "webfetch: {reason} detected for {url}, retrying with fallback User-Agent (attempt {}/{})",
                    attempt + 2,
                    USER_AGENTS.len(),
                ));
                last_err = Some(anyhow::anyhow!(
                    "anti-bot challenge ({reason}), retrying with different browser fingerprint"
                ));
                continue;
            }

            return Ok(Attempt::Done(FetchedPage {
                url: url.to_string(),
                status: status.as_u16(),
                body,
                content_type,
                resp_headers,
                byte_truncated: truncated,
                fallback_ua: attempt > 0,
                hops,
            }));
        }

        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("webfetch: all attempts failed")))
    }

    fn build_request(
        &self,
        client: &reqwest::Client,
        url: &str,
        params: &WebFetchInput,
        options: RequestOptions<'_>,
    ) -> Result<reqwest::Request> {
        let RequestOptions {
            method,
            drop_body,
            user_agent,
            timeout,
        } = options;
        let method_ = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| anyhow::anyhow!("unsupported HTTP method `{method}`"))?;
        let bodyless = drop_body || matches!(method_, reqwest::Method::GET | reqwest::Method::HEAD);
        let mut builder = client
            .request(method_, url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .timeout(timeout);

        // `send` would otherwise set `Content-Length: 0` on bodyless requests.
        if bodyless {
            builder = builder.header(reqwest::header::CONTENT_LENGTH, 0);
        }

        if let Some(headers) = &params.headers {
            for (key, value) in headers {
                if key.eq_ignore_ascii_case("user-agent") {
                    continue;
                }
                // A malformed header must not abort the fetch; the transport
                // rejects it and the request proceeds without it.
                if let (Ok(name), Ok(header_value)) = (
                    reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                    reqwest::header::HeaderValue::from_str(value),
                ) {
                    builder = builder.header(name, header_value);
                } else {
                    crate::logging::debug(&format!(
                        "webfetch: ignoring malformed header `{key}` for {url}"
                    ));
                }
            }
        }

        if !bodyless && let Some(body) = &params.body {
            // Auto-detect JSON if body starts with { or [
            let content_type =
                if body.trim_start().starts_with('{') || body.trim_start().starts_with('[') {
                    "application/json"
                } else {
                    "application/x-www-form-urlencoded"
                };
            // Allow user-specified Content-Type to override. Looked up
            // case-insensitively: HTTP header names are case-insensitive, and
            // models send `Content-Type` at least as often as `content-type`.
            let user_ct = params.headers.as_ref().and_then(|h| {
                h.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.as_str())
            });
            builder = builder
                .header(
                    reqwest::header::CONTENT_TYPE,
                    user_ct.unwrap_or(content_type),
                )
                .body(body.clone());
        }

        Ok(builder.build()?)
    }
}

/// Format a completed fetch for the model.
///
/// The call site passes a selector, so production goes through
/// [`render_page_with_selector`]; this arity is the test entry point for the
/// unscoped path, which is what most extraction assertions exercise.
#[cfg(test)]
fn render_page(page: &FetchedPage, format: &str, start_url: &str) -> String {
    render_page_with_selector(page, format, start_url, None)
}

/// [`render_page`] with optional CSS-selector scoping.
///
/// When `selector` matches, extraction is confined to the first matching
/// element's content, which is how a 5 MB application shell is reduced to the
/// few hundred words that actually matter.
fn render_page_with_selector(
    page: &FetchedPage,
    format: &str,
    start_url: &str,
    selector: Option<&str>,
) -> String {
    let is_html = page.content_type.contains("text/html");
    // Scope the body before any extraction so both `text` and `markdown` (and
    // the SPA-shell measurement below) see the same region.
    let scoped;
    let source: &str = match selector.filter(|s| !s.trim().is_empty()) {
        Some(sel) if is_html => match extract_selector(&page.body, sel) {
            Some(fragment) => {
                scoped = fragment;
                &scoped
            }
            // A selector that matches nothing is reported, not silently
            // ignored: the caller needs to know the path was wrong.
            None => {
                return format!(
                    "Fetched {} ({:.1}KB)\nSelector `{sel}` matched no element in the response. \
                     Re-check the selector or fetch without it.\n",
                    page.url,
                    page.body.len() as f64 / 1024.0,
                );
            }
        },
        _ => &page.body,
    };

    let output = match format {
        "html" => source.to_string(),
        "text" => html_to_text(source),
        // `markdown` and any unrecognised value both render HTML as markdown;
        // non-HTML payloads (JSON, CSV, source) pass through untouched.
        _ if is_html => html_to_markdown(source),
        _ => source.to_string(),
    };

    let full_len = output.len();
    let (output, output_truncated) = truncate_output(output);

    let mut header = String::with_capacity(160);
    header.push_str(&format!(
        "Fetched {} ({:.1}KB, {} lines)\n",
        page.url,
        full_len as f64 / 1024.0,
        output.lines().count(),
    ));
    if page.status >= 400 {
        // A 4xx/5xx is a result the caller acts on ("this path does
        // not exist"), stated plainly at the top — not a tool error.
        let reason = reqwest::StatusCode::from_u16(page.status)
            .ok()
            .and_then(|code| code.canonical_reason())
            .unwrap_or("");
        header.push_str(&format!("HTTP {} {}\n", page.status, reason));
    }
    if page.url != start_url {
        // Redirection is security-relevant, so say it happened rather than
        // silently reporting the final URL as if it were the requested one.
        header.push_str(&format!(
            "(followed {} redirect(s) from {start_url})\n",
            page.hops
        ));
    }
    if page.fallback_ua {
        header.push_str("(retrieved with fallback User-Agent after anti-bot challenge)\n");
    }
    if page.byte_truncated {
        header.push_str(&format!(
            "(body exceeded the {} byte limit and was cut short)\n",
            MAX_SIZE
        ));
    }
    // A page whose rendered text is tiny while its markup is large is a
    // client-side application shell, not an empty document. Saying so is the
    // difference between "the target has no content" (wrong) and "this needs a
    // real browser" (actionable).
    if let Some(shell) = detect_spa_shell(source, full_len) {
        header.push_str(&shell);
        header.push('\n');
    }
    for name in ["set-cookie", "location", "content-security-policy"] {
        if let Some(value) = page.resp_headers.get(name) {
            header.push_str(name);
            header.push_str(": ");
            header.push_str(value);
            header.push('\n');
        }
    }

    if output_truncated {
        let saved_k = (full_len - output.len()) / 4 / 1000;
        header.push('\n');
        header.push_str(&format!(
            "[Truncated: ~{saved_k}k tokens saved — fetch a more specific URL, add a `selector`, or anchor for the rest]"
        ));
    }

    format!("{header}\n\n{output}")
}

/// Minimum markup size for a document to be considered a possible SPA shell.
const SPA_SHELL_MARKUP_BYTES: usize = 50_000;
/// Extracted-text floor below which a large document is treated as a shell.
const SPA_SHELL_TEXT_FLOOR: usize = 200;

/// Flag a client-side application shell: little extracted text inside a large
/// document. Returns the advisory line to place in the header, or `None` when
/// the page has enough text to be treated as real content.
///
/// This is deliberately typed and non-fatal — the (small) extracted text is
/// still returned, because "the shell plus its `<title>`/`<noscript>`" is more
/// useful than a bare failure.
fn detect_spa_shell(html: &str, extracted_len: usize) -> Option<String> {
    if html.len() < SPA_SHELL_MARKUP_BYTES || extracted_len >= SPA_SHELL_TEXT_FLOOR {
        return None;
    }
    let scripts = html_regex::script()
        .map(|re| re.find_iter(html).count())
        .unwrap_or(0);
    Some(format!(
        "(client-side application shell: {extracted_len} chars of text in a {}KB document, \
         {scripts} <script> block(s). Re-fetching or adding a `selector` cannot help; use the \
         browser tool to render it, or fetch the API the app calls.)",
        html.len() / 1024
    ))
}

/// Truncate at a char boundary, preferring to cut at the last newline so the tail
/// is not a half-formed line.
pub(crate) fn truncate_output(output: String) -> (String, bool) {
    if output.len() <= MAX_OUTPUT_BYTES {
        return (output, false);
    }
    let mut cut = MAX_OUTPUT_BYTES;
    while cut > 0 && !output.is_char_boundary(cut) {
        cut -= 1;
    }
    let slice = &output[..cut];
    let cut = match slice.rfind('\n') {
        Some(nl) if nl > MAX_OUTPUT_BYTES / 2 => nl,
        _ => cut,
    };
    (output[..cut].to_string(), true)
}

pub(crate) mod html_regex {
    use regex::Regex;
    use std::sync::OnceLock;

    fn compile_regex(pattern: &str, label: &str) -> Option<Regex> {
        match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(err) => {
                crate::logging::warn(&format!(
                    "webfetch: failed to compile static regex {label}: {}",
                    err
                ));
                None
            }
        }
    }

    macro_rules! static_regex {
        ($name:ident, $pat:expr_2021) => {
            pub fn $name() -> Option<&'static Regex> {
                static RE: OnceLock<Option<Regex>> = OnceLock::new();
                RE.get_or_init(|| compile_regex($pat, stringify!($name)))
                    .as_ref()
            }
        };
    }

    static_regex!(script, r"(?is)<script[^>]*>.*?</script>");
    static_regex!(style, r"(?is)<style[^>]*>.*?</style>");
    // Match attribute values (which may themselves contain `>`) before falling
    // back to bare `>`-terminated content, so tags carrying JSON payloads such as
    // Parsoid's `data-mw` do not leak their contents into the output.
    static_regex!(
        tag,
        r#"(?s)</?[A-Za-z!/][^\s/>]*(?:\s+[^\s=/>]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*))?)*\s*/?>"#
    );
    static_regex!(whitespace, r"\n\s*\n\s*\n");
    // Runs of empty markdown list items left behind after tag stripping.
    static_regex!(empty_bullets, r"(?m)^[ \t]*-[ \t]*$\n?");

    /// HTML elements whose content is non-prose by specification: navigation,
    /// complementary/tangential content, interactive controls, and embedded
    /// non-text resources. This is deliberately limited to elements whose *spec
    /// definition* excludes primary content, so it generalizes across sites
    /// rather than encoding any single site's markup.
    ///
    /// Notably excludes `<header>`, which commonly wraps the article `<h1>`,
    /// byline, and publication date, and `<footer>`, which can carry
    /// article-level attribution when nested inside `<article>`.
    const CHROME_TAGS: [&str; 10] = [
        "nav", "aside", "form", "noscript", "svg", "iframe", "template", "select", "dialog",
        "canvas",
    ];

    static CHROME: OnceLock<Vec<Regex>> = OnceLock::new();

    pub fn chrome() -> &'static [Regex] {
        CHROME.get_or_init(|| {
            CHROME_TAGS
                .iter()
                .filter_map(|tag| {
                    compile_regex(&format!(r"(?is)<{tag}\b[^>]*>.*?</{tag}\s*>"), "chrome")
                })
                .collect()
        })
    }
    static_regex!(link, r#"(?i)<a[^>]*href=["']([^"']+)["'][^>]*>([^<]*)</a>"#);
    static_regex!(strong, r"(?i)<(?:strong|b)>([^<]*)</(?:strong|b)>");
    static_regex!(em, r"(?i)<(?:em|i)>([^<]*)</(?:em|i)>");
    static_regex!(code, r"(?i)<code>([^<]*)</code>");
    static_regex!(pre_code, r"(?is)<pre[^>]*><code[^>]*>(.+?)</code></pre>");
    static_regex!(li, r"(?i)<li[^>]*>");
    // HTML comments frequently contain build metadata, conditional markup, and
    // commented-out blocks, none of which are rendered content.
    static_regex!(comment, r"(?s)<!--.*?-->");

    static H_OPEN: OnceLock<Option<[Regex; 6]>> = OnceLock::new();
    static H_CLOSE: OnceLock<Option<[Regex; 6]>> = OnceLock::new();

    pub fn h_open() -> Option<&'static [Regex; 6]> {
        H_OPEN
            .get_or_init(|| {
                let mut compiled = Vec::with_capacity(6);
                for i in 0..6 {
                    let pattern = format!(r"(?i)<h{}[^>]*>", i + 1);
                    compiled.push(compile_regex(&pattern, "heading open")?);
                }
                compiled.try_into().ok()
            })
            .as_ref()
    }

    pub fn h_close() -> Option<&'static [Regex; 6]> {
        H_CLOSE
            .get_or_init(|| {
                let mut compiled = Vec::with_capacity(6);
                for i in 0..6 {
                    let pattern = format!(r"(?i)</h{}>", i + 1);
                    compiled.push(compile_regex(&pattern, "heading close")?);
                }
                compiled.try_into().ok()
            })
            .as_ref()
    }
}

/// Apply `re` to `input`, consuming the buffer without a redundant copy.
///
/// Every stage of HTML conversion used to read
/// `text = re.replace_all(&text, "").to_string()`. `replace_all` already
/// returns an owned `String` whenever it changed anything, so the trailing
/// `.to_string()` cloned the entire buffer again — and the pipeline runs 15
/// (text) to 25 (markdown) regex passes over a body that reaches 5 MB. That
/// was ~100 MB of pointless allocation and memcpy per fetch.
///
/// The `is_match` pre-check is the second half of the fix: for a pattern that
/// does not occur (`<canvas>`, `<dialog>`, `&quot;` — the common case on any
/// given page) the buffer is handed straight back, so neither the match nor
/// the copy happens.
fn replace_owned(input: String, re: &regex::Regex, replacement: &str) -> String {
    if !re.is_match(&input) {
        return input;
    }
    match re.replace_all(&input, replacement) {
        std::borrow::Cow::Owned(out) => out,
        std::borrow::Cow::Borrowed(_) => unreachable!("is_match passed, so replace_all must own"),
    }
}

/// As [`replace_owned`], for replacements driven by a closure over captures.
fn replace_owned_with(
    input: String,
    re: &regex::Regex,
    replacement: impl FnMut(&regex::Captures<'_>) -> String,
) -> String {
    if !re.is_match(&input) {
        return input;
    }
    match re.replace_all(&input, replacement) {
        std::borrow::Cow::Owned(out) => out,
        std::borrow::Cow::Borrowed(_) => unreachable!("is_match passed, so replace_all must own"),
    }
}

/// `String::replace` for single-call-site patterns, skipping the allocation
/// when the needle is absent.
fn replace_str_owned(input: String, needle: &str, replacement: &str) -> String {
    if !input.contains(needle) {
        return input;
    }
    input.replace(needle, replacement)
}

/// Decode the five named entities plus numeric references. Unbounded `&amp;`
/// handling needs care: `&amp;lt;` decodes to `&lt;`, not `<`, so this runs
/// last among the literal replacements and cannot re-introduce markup.
fn decode_entities(mut text: String) -> String {
    text = replace_str_owned(text, "&nbsp;", " ");
    text = replace_str_owned(text, "&lt;", "<");
    text = replace_str_owned(text, "&gt;", ">");
    text = replace_str_owned(text, "&quot;", "\"");
    text = replace_str_owned(text, "&#39;", "'");
    // `&amp;` last: decoding it first would let `&amp;lt;` collapse into `<`.
    replace_str_owned(text, "&amp;", "&")
}

pub(crate) fn html_to_text(html: &str) -> String {
    let (Some(script), Some(style), Some(tag), Some(whitespace)) = (
        html_regex::script(),
        html_regex::style(),
        html_regex::tag(),
        html_regex::whitespace(),
    ) else {
        return html.trim().to_string();
    };

    // A payload with no markup at all needs none of the tag passes below.
    if !html.contains('<') {
        return collapse_whitespace(html, whitespace);
    }

    let mut text = html.to_string();
    text = replace_owned(text, script, "");
    text = replace_owned(text, style, "");
    if let Some(comment) = html_regex::comment() {
        text = replace_owned(text, comment, "");
    }
    for re in html_regex::chrome() {
        text = replace_owned(text, re, "");
    }

    text = replace_str_owned(text, "<br>", "\n");
    text = replace_str_owned(text, "<br/>", "\n");
    text = replace_str_owned(text, "<br />", "\n");
    text = replace_str_owned(text, "</p>", "\n\n");
    text = replace_str_owned(text, "</div>", "\n");
    text = replace_str_owned(text, "</li>", "\n");
    text = replace_str_owned(text, "</tr>", "\n");

    text = replace_owned(text, tag, "");

    text = decode_entities(text);

    collapse_whitespace(&text, whitespace).trim().to_string()
}

/// Collapse runs of blank lines to one, but only *outside* fenced code blocks.
///
/// The previous unconditional `replace_all` also rewrote blank lines inside
/// ``` fences, which is where blank lines carry meaning: a stack trace, a
/// diff, or a Python function's two blank lines all get silently reflowed, and
/// the model then reasons about code that is not what the file says. For a
/// security tool this is the worst kind of error — a wrong payload looks right.
fn collapse_whitespace(text: &str, whitespace: &regex::Regex) -> String {
    if !text.contains("```") {
        return apply_regex(text, whitespace, "\n\n");
    }
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.split_inclusive('\n') {
        // A fence is a line that opens or closes with ``` (optionally
        // indented, optionally language-tagged). Toggling per line keeps
        // ``` inside a code sample from ending the block early only in the
        // exact case where it is itself a fence delimiter, which is the correct
        // reading of CommonMark for this purpose.
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
        } else {
            out.push_str(&apply_regex(line, whitespace, "\n\n"));
        }
    }
    out
}

fn apply_regex(text: &str, re: &regex::Regex, replacement: &str) -> String {
    match re.replace_all(text, replacement) {
        std::borrow::Cow::Owned(out) => out,
        std::borrow::Cow::Borrowed(out) => out.to_string(),
    }
}

/// Render one anchor as markdown, dropping targets that cost more context than
/// they convey.
///
/// Three general cases, none specific to any site:
/// - Empty anchor text means the link is a bare icon or control. Emitting
///   `[](url)` conveys nothing, so the whole link is dropped.
/// - Overlong targets are encoded payloads rather than addresses; the anchor
///   text is kept and the target dropped.
/// - Pure in-page fragments (`#foo`) are navigation aids with no destination
///   content, so the text is kept and the target dropped.
pub(crate) fn render_link(href: &str, text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') || href.chars().count() > MAX_URL_CHARS {
        return text.to_string();
    }
    format!("[{text}]({href})")
}

pub(crate) fn html_to_markdown(html: &str) -> String {
    let (
        Some(script),
        Some(style),
        Some(link),
        Some(strong),
        Some(em),
        Some(code),
        Some(pre_code),
        Some(li),
        Some(tag),
        Some(whitespace),
    ) = (
        html_regex::script(),
        html_regex::style(),
        html_regex::link(),
        html_regex::strong(),
        html_regex::em(),
        html_regex::code(),
        html_regex::pre_code(),
        html_regex::li(),
        html_regex::tag(),
        html_regex::whitespace(),
    )
    else {
        return html.trim().to_string();
    };

    // Plain-text payloads (JSON, source code, CSV) never contain markup, so
    // every tag pass below is provably a no-op. Skipping them also avoids
    // mangling code that happens to contain `<foo>` in a string literal.
    if !html.contains('<') {
        return decode_entities(html.to_string()).trim().to_string();
    }

    // Fenced code is extracted *before* the inline-element passes, because
    // `<strong>`, `<em>`, `<code>` and `<li>` are all replaced wholesale
    // downstream — a `**` inside a stack trace or a diff would otherwise be
    // rewritten as markdown emphasis, and an `_var_` in a Python payload would
    // lose characters. Fences are then re-inserted at the end, after the
    // entity decode, so their contents are never entity-expanded either.
    let (code_blocks, mut md) = extract_code_blocks(html);
    md = replace_owned(md, script, "");
    md = replace_owned(md, style, "");
    if let Some(comment) = html_regex::comment() {
        md = replace_owned(md, comment, "");
    }
    for re in html_regex::chrome() {
        md = replace_owned(md, re, "");
    }

    if let (Some(h_open), Some(h_close)) = (html_regex::h_open(), html_regex::h_close()) {
        for i in 0..6 {
            md = replace_owned(md, &h_open[i], &format!("\n{} ", "#".repeat(i + 1)));
            md = replace_owned(md, &h_close[i], "\n");
        }
    }

    md = replace_owned_with(md, link, |caps: &regex::Captures<'_>| {
        render_link(
            caps.get(1).map_or("", |m| m.as_str()),
            caps.get(2).map_or("", |m| m.as_str()),
        )
    });
    md = replace_owned(md, strong, "**$1**");
    md = replace_owned(md, em, "*$1*");
    // `<pre>` blocks that are already parked are dropped from the working
    // text; the remainder still needs the inline `<code>` treatment.
    md = replace_owned(md, code, "`$1`");
    md = replace_owned(md, pre_code, "\n```\n$1\n```\n");
    md = replace_owned(md, li, "\n- ");

    md = replace_str_owned(md, "<br>", "\n");
    md = replace_str_owned(md, "<br/>", "\n");
    md = replace_str_owned(md, "<br />", "\n");
    md = replace_str_owned(md, "</p>", "\n\n");

    md = replace_owned(md, tag, "");

    md = decode_entities(md);

    if let Some(empty_bullets) = html_regex::empty_bullets() {
        md = replace_owned(md, empty_bullets, "");
    }

    // Put the verbatim code back, and only then collapse blank lines: the
    // collapse now skips fence interiors, so a stack trace keeps its spacing.
    md = restore_code_blocks(&code_blocks, &md);
    collapse_whitespace(&md, whitespace).trim().to_string()
}

/// Scope an HTML document to the first element matching a simple CSS selector.
///
/// Supports the subset that covers how content regions are actually marked up:
/// a bare tag (`main`), an id (`#content`), a class (`.article-body`), and the
/// `tag.class`/`tag#id` combination. Attribute selectors, descendant
/// combinators and pseudo-classes are out of scope — this is a context-budget
/// tool, not a CSS engine, and a wrong match is worse than no match, so an
/// unrecognised selector returns `None`.
///
/// Matching is on the opening tag; the returned fragment is the element's
/// outer HTML (opening tag through its matching close, honouring nesting of the
/// same tag). It is then run through the normal extraction pipeline.
fn extract_selector(html: &str, selector: &str) -> Option<String> {
    let sel = selector.trim();
    if sel.is_empty() {
        return None;
    }
    // Split `tag#id` / `tag.class` / `#id` / `.class` / `tag`.
    let (tag, id, class) = parse_simple_selector(sel)?;
    let opening = html_regex::tag()?;
    for mat in opening.find_iter(html) {
        let raw = mat.as_str();
        // Only opening tags carry an element we can scope to.
        if raw.starts_with("</") || raw.starts_with("<!") {
            continue;
        }
        let Some(name) = tag_name(raw) else {
            continue;
        };
        if let Some(want) = tag.as_deref()
            && !name.eq_ignore_ascii_case(want)
        {
            continue;
        }
        if let Some(want) = id.as_deref()
            && attribute_value(raw, "id") != Some(want)
        {
            continue;
        }
        if let Some(want) = class.as_deref()
            && !attribute_tokens(raw, "class").any(|c| c == want)
        {
            continue;
        }
        // Found the element; take its outer HTML by counting same-name
        // open/close tags so a nested `<div>` does not end it early.
        let start = mat.start();
        let end = element_end(html, start, &name, opening)?;
        return Some(html[start..end].to_string());
    }
    None
}

/// Parse a simple CSS selector into `(tag, id, class)`.
///
/// Returns `None` for a selector this extractor cannot honour, so the caller
/// reports "matched no element" rather than silently returning the whole page.
fn parse_simple_selector(sel: &str) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let mut rest = sel.trim();
    // A tag is a leading run of name characters.
    let tag_len = rest.find(['#', '.']).unwrap_or(rest.len());
    let (tag, tail) = rest.split_at(tag_len);
    rest = tail;
    let mut id = None;
    let mut class = None;
    while !rest.is_empty() {
        let (kind, remainder) = rest.split_at(1);
        let name_len = remainder.find(['#', '.']).unwrap_or(remainder.len());
        let (name, remainder) = remainder.split_at(name_len);
        if name.is_empty() || !name.chars().all(is_css_name_char) {
            return None;
        }
        match kind {
            "#" if id.is_none() => id = Some(name.to_string()),
            "." if class.is_none() => class = Some(name.to_string()),
            _ => return None,
        }
        rest = remainder;
    }
    if tag.is_empty() && id.is_none() && class.is_none() {
        return None;
    }
    if !tag.is_empty() && !tag.chars().all(is_css_name_char) {
        return None;
    }
    Some(((!tag.is_empty()).then(|| tag.to_string()), id, class))
}

/// Characters permitted inside a CSS identifier for our purposes.
fn is_css_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')
}

/// The lowercased element name from an opening tag's raw text.
fn tag_name(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('<')?.trim_start_matches('/');
    let name: String = inner
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Value of a (double- or single-quoted, or bare) attribute in a tag's text.
fn attribute_value<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let lower = raw.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(&needle) {
        let at = from + rel;
        // Require a word boundary before the attribute name, so `data-id`
        // does not satisfy a request for `id`.
        let preceded_ok = at == 0
            || !raw[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if preceded_ok {
            let value_start = at + needle.len();
            let value = &raw[value_start..];
            let value = value.trim_start();
            return Some(match value.chars().next()? {
                q @ ('"' | '\'') => value[1..].split(q).next().unwrap_or(""),
                _ => value
                    .split(|c: char| c.is_whitespace() || c == '>')
                    .next()
                    .unwrap_or(""),
            });
        }
        from = at + needle.len();
    }
    None
}

/// Whitespace-separated tokens of an attribute value (used for `class`).
fn attribute_tokens<'a>(raw: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    attribute_value(raw, name).unwrap_or("").split_whitespace()
}

/// Find the end (byte offset, exclusive) of the element whose opening tag
/// begins at `start`, by counting same-name opening and closing tags.
///
/// A same-name nested element increments the depth, so the outer element's
/// true close is returned rather than the first inner one.
fn element_end(html: &str, start: usize, name: &str, tag: &regex::Regex) -> Option<usize> {
    // Depth 1 is the element whose opening tag begins at `start`.
    let mut depth = 1usize;
    for mat in tag.find_iter(&html[start..]) {
        let raw = mat.as_str();
        let Some(found) = tag_name(raw) else {
            continue;
        };
        if !found.eq_ignore_ascii_case(name) {
            continue;
        }
        if raw.starts_with("<!") {
            continue;
        }
        let absolute = start + mat.start();
        if absolute == start {
            // The opening tag we came here for is already counted.
            if raw.ends_with("/>") || is_void_element(name) {
                return Some(start + mat.end());
            }
            continue;
        }
        if raw.starts_with("</") {
            depth -= 1;
            if depth == 0 {
                return Some(start + mat.end());
            }
        } else if raw.ends_with("/>") || is_void_element(name) {
            // Self-closing or void: opens and closes in one tag, no change.
        } else {
            depth += 1;
        }
    }
    // Unclosed element: take the rest of the document rather than nothing.
    Some(html.len())
}

/// HTML void elements, which never have a closing tag.
fn is_void_element(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Placeholder that survives the inline-element passes untouched.
///
/// Chosen from characters that no tag-stripping or emphasis rule rewrites, and
/// that cannot appear in a URL or attribute value left in the working text.
const CODE_PLACEHOLDER: &str = "\u{0}alphacode-code-\u{0}";

/// Lift every `<pre>` block out of the document, leaving a placeholder.
///
/// Returns the extracted bodies alongside the working text so the caller can
/// re-insert them verbatim.
fn extract_code_blocks(html: &str) -> (Vec<String>, String) {
    let Some(pre) = html_regex::pre_code() else {
        return (Vec::new(), html.to_string());
    };
    let mut blocks = Vec::new();
    let stripped = pre.replace_all(html, |caps: &regex::Captures<'_>| {
        // Entity-decode the body once, here, so a code sample that shows
        // `&lt;div&gt;` is rendered as the markup it documents. The result is
        // never re-processed, so it cannot be re-expanded.
        let body = caps.get(1).map_or("", |m| m.as_str());
        blocks.push(decode_entities(body.to_string()));
        CODE_PLACEHOLDER.to_string()
    });
    (blocks, stripped.into_owned())
}

/// Re-insert the parked `<pre>` bodies as fenced blocks.
fn restore_code_blocks(blocks: &[String], md: &str) -> String {
    if blocks.is_empty() || !md.contains(CODE_PLACEHOLDER) {
        return md.to_string();
    }
    let mut out = md.to_string();
    for block in blocks {
        let Some(pos) = out.find(CODE_PLACEHOLDER) else {
            break;
        };
        let replacement = format!("\n```\n{block}\n```\n");
        out.replace_range(pos..pos + CODE_PLACEHOLDER.len(), &replacement);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_budget_is_one_deadline_across_hops() {
        let deadline = Instant::now() + Duration::from_secs(30);
        let first = remaining_budget(deadline, 30).unwrap();
        assert!(first <= Duration::from_secs(30));
        assert!(first > Duration::from_secs(29));

        // A hop that arrives after the deadline gets no fresh budget.
        let expired = Instant::now() - Duration::from_secs(1);
        let error = remaining_budget(expired, 30).unwrap_err();
        assert!(
            error.to_string().contains("total deadline of 30s"),
            "{error}"
        );
    }

    #[test]
    fn pinned_client_cache_expires() {
        let inserted = Instant::now();
        assert!(pinned_client_fresh(
            inserted,
            inserted + Duration::from_secs(1)
        ));
        assert!(!pinned_client_fresh(inserted, inserted + PINNED_CLIENT_TTL));
        // Bounds stay hard but cover agent cadence / breadth runs:
        // past the old 30s TTL an entry is still reusable, and the
        // cache holds more than the old 32 hosts before evicting.
        assert!(pinned_client_fresh(
            inserted,
            inserted + Duration::from_secs(31)
        ));
        assert_eq!(PINNED_CLIENT_TTL, Duration::from_secs(120));
        assert_eq!(PINNED_CLIENT_LIMIT, 128);
    }

    fn direct_fetch_test_context() -> ToolContext {
        ToolContext {
            session_id: "webfetch-tls-diagnostic".into(),
            message_id: "diagnostic".into(),
            tool_call_id: "fetch".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        }
    }

    #[tokio::test]
    async fn legacy_insecure_flag_is_rejected_before_network_access() {
        let tool = WebFetchTool::new();
        let error = tool
            .execute(
                json!({"url": "https://example.invalid/", "insecure": true}),
                direct_fetch_test_context(),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("does not permit disabling TLS"),
            "{error:#}"
        );
    }

    #[test]
    fn legacy_insecure_flag_is_only_rejected_when_explicitly_true() {
        for input in [
            json!({}),
            json!({"insecure": false}),
            json!({"insecure": "true"}),
            json!({"insecure": 1}),
        ] {
            assert!(reject_tls_verification_bypass(&input).is_ok());
        }
        let error = reject_tls_verification_bypass(&json!({"insecure": true})).unwrap_err();
        assert!(error.to_string().contains("does not permit disabling TLS"));

        let schema = WebFetchTool::new().parameters_schema();
        assert!(schema["properties"].get("insecure").is_none());
    }

    #[test]
    fn transport_errors_preserve_the_certificate_cause_and_actionable_recovery() {
        let error = anyhow::anyhow!("invalid peer certificate: NotValidForName")
            .context("error sending request for url");
        let message = transport_error(error).to_string();
        assert!(message.contains("NotValidForName"));
        assert!(message.contains("cannot be disabled"));
        assert!(message.contains("certificate-matching hostname"));
        let other = transport_error(anyhow::anyhow!(
            "connection refused for https://example.com/certificate"
        ))
        .to_string();
        assert!(other.contains("connection refused"));
    }

    #[test]
    fn strips_non_prose_elements() {
        let html = "<nav><a href='/x'>Menu</a></nav><p>Body text</p>\
                    <aside>Related</aside><form><select><option>Pick</option></select></form>";
        let md = html_to_markdown(html);
        assert!(md.contains("Body text"));
        assert!(!md.contains("Menu"), "nav should be dropped: {md}");
        assert!(!md.contains("Related"), "aside should be dropped: {md}");
        assert!(
            !md.contains("Pick"),
            "form controls should be dropped: {md}"
        );
    }

    #[test]
    fn keeps_article_header_and_footer_content() {
        // <header> usually holds the title/byline and <footer> can hold
        // article attribution, so neither is treated as chrome.
        let html = "<article><header><h1>Real Title</h1><p>By Author</p></header>\
                    <p>Body</p><footer>Published 2026</footer></article>";
        let md = html_to_markdown(html);
        for needle in ["Real Title", "By Author", "Body", "Published 2026"] {
            assert!(md.contains(needle), "{needle} missing from {md}");
        }
    }

    #[test]
    fn drops_empty_links_and_overlong_targets() {
        assert_eq!(render_link("https://example.com", ""), "");
        assert_eq!(render_link("#section", "Jump"), "Jump");
        let long = format!("https://example.com/?code={}", "a".repeat(MAX_URL_CHARS));
        assert_eq!(render_link(&long, "Run"), "Run");
        assert_eq!(
            render_link("https://example.com", "Home"),
            "[Home](https://example.com)"
        );
    }

    #[test]
    fn strips_html_comments() {
        let md = html_to_markdown("<p>Keep</p><!-- build:12345 drop me -->");
        assert!(md.contains("Keep"));
        assert!(!md.contains("drop me"), "comment retained: {md}");
    }

    #[test]
    fn does_not_leak_attributes_containing_angle_brackets() {
        // Parsoid-style tags embed JSON in attributes; a naive `<[^>]+>` regex
        // stops at the first `>` inside the value and dumps the rest as text.
        let html = r#"<span data-mw='{"wt":"[[a]] > [[b]]"}'>Visible</span>"#;
        let text = html_to_text(html);
        assert_eq!(text, "Visible");
    }

    #[test]
    fn normalizes_accepted_url_spellings() {
        // Whitespace, a mixed-case scheme, and a scheme-less host are all
        // shapes models emit and all resolve to the same absolute URL.
        assert_eq!(
            normalize_target_url("  https://example.com/a  ").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            normalize_target_url("HTTP://Example.com/a").unwrap(),
            "HTTP://Example.com/a"
        );
        assert_eq!(
            normalize_target_url("example.com/api").unwrap(),
            "https://example.com/api"
        );
        assert_eq!(
            normalize_target_url("example.com:8443/health").unwrap(),
            "https://example.com:8443/health"
        );
        assert_eq!(
            normalize_target_url("//example.com/x").unwrap(),
            "https://example.com/x"
        );
    }

    /// A redirected fetch must report both URLs and the *real* hop count.
    /// The count was hard-coded to 0 in `Attempt::Done`, so every redirected
    /// fetch told the model "followed 0 redirect(s)" — which reads as "this
    /// went straight there" and hides exactly the hop the model needs to see.
    #[test]
    fn render_page_reports_the_hop_count_it_was_given() {
        let page = |url: &str, hops: usize| FetchedPage {
            url: url.to_string(),
            status: 200,
            body: "hello".to_string(),
            content_type: "text/plain".to_string(),
            resp_headers: HashMap::new(),
            byte_truncated: false,
            fallback_ua: false,
            hops,
        };
        let start = "https://example.com/";

        let direct = render_page(&page(start, 0), "text", start);
        assert!(
            !direct.contains("redirect"),
            "an unredirected fetch must not claim it followed redirects: {direct}"
        );

        let redirected = render_page(&page("https://www.example.org/", 2), "text", start);
        assert!(
            redirected.contains("followed 2 redirect(s) from https://example.com/"),
            "hop count not reported: {redirected}"
        );
        assert!(
            redirected.contains("https://www.example.org/"),
            "final URL not reported: {redirected}"
        );
    }

    #[test]
    fn render_page_states_an_error_status_as_a_result() {
        // A 404 is a completed fetch with a negative result; the
        // rendered page states the status instead of the fetch
        // failing as a tool error.
        let page = FetchedPage {
            url: "https://example.com/missing".to_string(),
            status: 404,
            body: "not here".to_string(),
            content_type: "text/plain".to_string(),
            resp_headers: HashMap::new(),
            byte_truncated: false,
            fallback_ua: false,
            hops: 0,
        };
        let out = render_page(&page, "text", "https://example.com/missing");
        assert!(out.contains("HTTP 404"), "status not stated: {out}");
        assert!(out.contains("not here"), "body missing: {out}");
    }

    #[test]
    fn dead_get_cache_is_scoped_by_session() {
        remember_dead_get("session-a", "https://example.com/gone");
        assert_eq!(
            dead_get_status("session-a", "https://example.com/gone"),
            Some(404)
        );
        assert_eq!(
            dead_get_status("session-b", "https://example.com/gone"),
            None
        );
        assert_eq!(
            dead_get_status("session-a", "https://example.com/other"),
            None
        );
    }

    #[test]
    fn rejects_non_http_schemes_and_bare_words() {
        for bad in [
            "file:///etc/passwd",
            "ftp://x.com",
            "gopher://x.com",
            "data:text/html,x",
        ] {
            let err = normalize_target_url(bad).unwrap_err().to_string();
            assert!(
                err.contains("not supported") || err.contains("must start with"),
                "unexpected error for {bad}: {err}"
            );
        }
        // A bare word with no dot or port is not a host, so it must not be
        // silently promoted to a web target.
        assert!(normalize_target_url("not a url").is_err());
        assert!(normalize_target_url("   ").is_err());
        // A colon followed by a non-numeric port is a malformed host, and must
        // not be read as a URL to send.
        assert!(normalize_target_url("example.com:notaport/x").is_err());
    }

    /// The classification above has to be right in both directions: a genuine
    /// host:port must survive, and a non-http scheme must not be mistaken for
    /// one. Both were wrong at some point during this fix.
    #[test]
    fn host_port_and_scheme_are_told_apart_correctly() {
        // Kept working: a dot-qualified host with a numeric port.
        for good in [
            "example.com:8443",
            "example.com:8443/health",
            "example.com:8443/a?b=c",
            "sub.example.co.uk:443/x",
        ] {
            assert_eq!(
                normalize_target_url(good).unwrap(),
                format!("https://{good}"),
                "{good} should have been accepted"
            );
        }
        // Rejected: schemes whose payload merely looks like `host:text`.
        for bad in [
            "javascript:alert(1)",
            "data:text/html,<script>x</script>",
            "vbscript:msgbox(1)",
        ] {
            assert!(
                normalize_target_url(bad).is_err(),
                "{bad} should have been rejected"
            );
        }
    }

    #[test]
    fn ssrf_guard_rejects_internal_targets() {
        // `guard_target` is async; these all fail before the DNS lookup, so a
        // single-threaded runtime is enough.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for bad in [
            "http://localhost/admin",
            "http://127.0.0.1:8080/",
            "http://127.1/",
            "http://0x7f.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://10.0.0.5/",
            "http://192.168.1.1/",
            "http://172.16.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://metadata.google.internal/",
            "http://100.100.100.200/",
            "http://foo.internal/",
            "http://2130706433/",
        ] {
            let err = rt.block_on(guard_target(bad)).unwrap_err().to_string();
            assert!(
                err.starts_with("Blocked:"),
                "expected a Blocked verdict for {bad}, got: {err}"
            );
        }
    }

    #[test]
    fn user_directed_policy_permits_loopback_only() {
        // The user-directed exception (a local lab declared in scope):
        // loopback passes, and only loopback. Every other non-public
        // range — and every metadata name — stays refused, and without
        // the exception the same loopback targets stay refused too
        // (covered by ssrf_guard_rejects_internal_targets above).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for allowed in [
            "http://127.0.0.1:3000/",
            "http://127.0.0.2:8080/lab",
            "http://localhost:3000/",
            "http://[::1]:3000/",
        ] {
            assert!(
                rt.block_on(guard_target_with_policy(allowed, true)).is_ok(),
                "user-directed loopback target {allowed} should pass"
            );
        }
        for bad in [
            "http://10.0.0.5/",
            "http://192.168.1.1/",
            "http://172.16.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://metadata.google.internal/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://foo.internal/",
            "http://foo.local/",
        ] {
            let err = rt
                .block_on(guard_target_with_policy(bad, true))
                .unwrap_err()
                .to_string();
            assert!(
                err.starts_with("Blocked:"),
                "expected a Blocked verdict for {bad} even with the exception, got: {err}"
            );
        }
        // Resolution-level: a name resolving to a mix of loopback and
        // private addresses is refused even with the exception.
        let mixed: Vec<std::net::IpAddr> = vec![
            "127.0.0.1".parse().expect("ip"),
            "192.168.1.1".parse().expect("ip"),
        ];
        assert!(check_resolved_addrs_with_policy("lab.test", &mixed, true).is_err());
        let loopback_only: Vec<std::net::IpAddr> =
            vec!["127.0.0.1".parse().expect("ip"), "::1".parse().expect("ip")];
        assert!(check_resolved_addrs_with_policy("localhost", &loopback_only, true).is_ok());
        assert!(check_resolved_addrs_with_policy("localhost", &loopback_only, false).is_err());
    }

    #[test]
    fn blocking_ssrf_guard_rejects_internal_targets_and_bad_schemes() {
        // The blocking form shares `checked_url_host` with the async guard;
        // every case here fails before (or without) DNS, so no network is
        // needed. Literal/resolved public checks live in the async tests.
        for bad in [
            "http://localhost/admin",
            "http://127.0.0.1:8080/",
            "http://[::1]/",
            "http://10.0.0.5/",
            "http://169.254.169.254/latest/meta-data/",
            "http://foo.internal/",
            "ftp://example.com/file",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(
                guard_target_blocking(bad).is_err(),
                "blocking guard should reject {bad}"
            );
        }
        // A literal public IP needs no DNS and must pass.
        assert!(guard_target_blocking("http://93.184.216.34/image.png").is_ok());
    }

    #[test]
    fn redirect_status_and_downgrade_rules() {
        assert!(is_redirect_status(reqwest::StatusCode::FOUND));
        assert!(is_redirect_status(reqwest::StatusCode::PERMANENT_REDIRECT));
        assert!(!is_redirect_status(reqwest::StatusCode::OK));

        // 303 always downgrades; 301/302 only for POST; 307/308 never do.
        assert!(redirect_downgrades_to_get(
            reqwest::StatusCode::SEE_OTHER,
            "POST"
        ));
        assert!(redirect_downgrades_to_get(
            reqwest::StatusCode::SEE_OTHER,
            "GET"
        ));
        assert!(redirect_downgrades_to_get(
            reqwest::StatusCode::FOUND,
            "POST"
        ));
        assert!(!redirect_downgrades_to_get(
            reqwest::StatusCode::FOUND,
            "GET"
        ));
        assert!(!redirect_downgrades_to_get(
            reqwest::StatusCode::TEMPORARY_REDIRECT,
            "POST"
        ));
    }

    #[test]
    fn anti_bot_detection_ignores_ordinary_prose() {
        // The old marker list treated "just a moment" and "ray id" as proof of
        // a challenge, so any article mentioning either paid a wasted request
        // per fetch. They are ordinary English.
        for prose in [
            "<html><body><h1>Wait just a moment</h1><p>An honest article about latency.</p></body></html>",
            "<html><body><p>Find the ray id in your render settings.</p></body></html>",
        ] {
            assert_eq!(
                detect_anti_bot_page(prose, None),
                None,
                "false positive on ordinary prose: {prose}"
            );
        }
    }

    #[test]
    fn anti_bot_detection_ignores_a_targets_own_json_error() {
        // A short API error is not an interstitial. The old rule keyed on the
        // string "access denied" in any short body, so a working endpoint's
        // `{"code":"access_denied"}` was reported as a captcha page and the
        // result was mislabelled "retrieved after anti-bot challenge".
        for api_error in [
            "{\"code\":\"access_denied\",\"message\":\"missing scope\"}",
            "{\"error\":\"access denied\",\"status\":403}",
            "access denied",
        ] {
            assert_eq!(
                detect_anti_bot_page(api_error, Some("application/json")),
                None,
                "JSON/plain error misread as a challenge page: {api_error}"
            );
        }
        // The genuine HTML interstitial for the same words is still caught.
        assert!(
            detect_anti_bot_page(
                "<html><head><title>Access denied</title></head><body>Access denied</body></html>",
                Some("text/html"),
            )
            .is_some()
        );
    }

    #[test]
    fn anti_bot_detection_catches_real_challenges() {
        for challenge in [
            "<html><head><title>Just a moment...</title><script src='/cdn-cgi/challenge-platform/h/b/orchestrate'></script></head></html>",
            "<html><body><div id='cf-browser-verification'>Verifying</div></body></html>",
            "<html><body>Please verify you are human</body></html>",
        ] {
            assert!(
                detect_anti_bot_page(challenge, None).is_some(),
                "missed a real challenge page: {challenge}"
            );
        }
        // A small denial page still trips the minimal-content heuristic.
        assert!(detect_anti_bot_page("<html><body>Access denied</body></html>", None).is_some());
    }

    #[test]
    fn anti_bot_scan_handles_multibyte_and_large_bodies() {
        // The scan window can land mid-codepoint; that must not panic and must
        // not stop a marker placed after the window from being ignored.
        let mut body = "é".repeat(ANTIBOT_SCAN_BYTES);
        assert_eq!(detect_anti_bot_page(&body, Some("text/html")), None);
        body.push_str("<div id='cf-browser-verification'>x</div>");
        // The marker is past the 16 KB window, so it is not scanned.
        assert_eq!(detect_anti_bot_page(&body, Some("text/html")), None);
    }

    #[test]
    fn anti_bot_vendor_markers_require_an_interstitial_document() {
        // A vendor marker quoted by a JSON or plain-text payload is
        // content, not a challenge: the marker branch is gated on an
        // HTML-ish content type, or absent type with markup present.
        let quoted = "{\"note\":\"cf-browser-verification checking your browser\"}";
        for content_type in [
            Some("application/json"),
            Some("application/json; charset=utf-8"),
            Some("text/plain"),
            None,
        ] {
            assert_eq!(
                detect_anti_bot_page(quoted, content_type),
                None,
                "quoted marker flagged for {content_type:?}"
            );
        }
        // The same marker in an HTML document still flags, with an
        // explicit HTML type or with markup and no type at all.
        let page = "<html><body><div id='cf-browser-verification'>x</div></body></html>";
        assert!(detect_anti_bot_page(page, Some("text/html; charset=utf-8")).is_some());
        assert!(detect_anti_bot_page(page, None).is_some());
        assert!(detect_anti_bot_page(page, Some("")).is_some());
        // JSON never interstitials, even when the string carries markup.
        assert_eq!(
            detect_anti_bot_page(
                "{\"html\":\"<html><body>access denied captcha</body></html>\"}",
                Some("application/json"),
            ),
            None
        );
    }

    #[test]
    fn anti_bot_header_requires_the_challenge_value() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("cf-mitigated", "other".parse().unwrap());
        assert_eq!(detect_anti_bot_headers(&headers), None);

        headers.insert("cf-mitigated", "challenge".parse().unwrap());
        assert!(detect_anti_bot_headers(&headers).is_some());

        headers.insert("cf-mitigated", " Challenge ".parse().unwrap());
        assert!(detect_anti_bot_headers(&headers).is_some());
    }

    #[test]
    fn allow_challenge_skips_detection_and_parses_tolerantly() {
        let page = "<html><body>checking your browser</body></html>";
        // Without the flag the verdict fires; with it, neither the header
        // signal nor the body scan produces one (so no retry ladder).
        assert!(anti_bot_challenge(false, None, page, "text/html").is_some());
        assert_eq!(anti_bot_challenge(true, None, page, "text/html"), None);
        assert_eq!(
            anti_bot_challenge(true, Some("challenge"), page, "text/html"),
            None
        );

        for (input, expected) in [
            (json!({"allow_challenge": true}), true),
            (json!({"allow_challenge": "true"}), true),
            (json!({"allow_challenge": false}), false),
            (json!({"allow_challenge": "false"}), false),
            (json!({}), false),
        ] {
            assert_eq!(
                WebFetchInput::from_value(&input).allow_challenge,
                expected,
                "{input}"
            );
        }

        let schema = WebFetchTool::new().parameters_schema();
        assert!(
            schema["properties"].get("allow_challenge").is_some(),
            "{schema}"
        );
        // All three escape hatches must be in the description the
        // model reads: raw body (format='html'), allow_challenge,
        // and partial (error-status/truncated) return.
        let tool = WebFetchTool::new();
        let description = tool.description();
        for term in [
            "format='html'",
            "allow_challenge:true",
            "Partial results are returned",
        ] {
            assert!(description.contains(term), "description missing {term}");
        }
    }

    #[test]
    fn entity_decoding_is_single_pass() {
        // `&amp;lt;` is the escaped form of `&lt;`. Decoding `&amp;` first
        // turned it into a real `<` and re-introduced markup.
        let decoded = decode_entities("&amp;lt;script&amp;gt;".to_string());
        assert_eq!(decoded, "&lt;script&gt;");
        assert!(!decoded.contains('<'));
    }

    #[test]
    fn code_blocks_keep_their_exact_contents() {
        // The inline-element passes used to rewrite code: `**` in a stack trace
        // became markdown emphasis, and a Python `a ** b` lost characters. A
        // wrong payload that still looks plausible is the worst failure mode
        // for a security tool.
        let html = "<p>Trace:</p><pre><code>  a ** b\n\n\n  &lt;div&gt; escaped\n</code></pre>";
        let md = html_to_markdown(html);
        assert!(
            md.contains("a ** b"),
            "emphasis characters were rewritten: {md}"
        );
        assert!(
            md.contains("<div> escaped"),
            "entities inside a code block were not decoded: {md}"
        );
    }

    #[test]
    fn blank_lines_inside_code_blocks_survive() {
        // A stack trace separated by blank lines must not be reflowed into a
        // single block; the model reads these to pick a payload.
        let html = "<pre><code>line1\n\n\nline2\n\n\n\nline3</code></pre>";
        let md = html_to_markdown(html);
        assert!(
            md.contains("line1\n\n\nline2"),
            "blank line collapsed: {md:?}"
        );
        assert!(
            md.contains("line2\n\n\n\nline3"),
            "blank lines collapsed: {md:?}"
        );
    }

    #[test]
    fn blank_lines_outside_code_blocks_still_collapse() {
        let html = "<p>one</p><div></div><div></div><div></div><p>two</p>";
        let md = html_to_markdown(html);
        assert!(!md.contains("\n\n\n"), "excess blank lines kept: {md:?}");
        assert!(md.contains("one") && md.contains("two"));
    }

    #[test]
    fn multiple_code_blocks_are_all_restored() {
        let html = "<pre><code>first</code></pre><p>between</p><pre><code>second</code></pre>";
        let md = html_to_markdown(html);
        assert!(md.contains("first"), "first block lost: {md}");
        assert!(md.contains("between"), "prose lost: {md}");
        assert!(md.contains("second"), "second block lost: {md}");
        assert!(!md.contains(CODE_PLACEHOLDER), "placeholder leaked: {md}");
    }

    #[test]
    fn plain_text_payloads_skip_the_tag_passes() {
        // JSON, source and CSV contain no markup, so every tag pass is a
        // no-op — and running them anyway is what turned a `<foo>` inside a
        // JSON string literal into a stripped tag.
        let json = r#"{"query": "select * from t where a < b", "n": 3}"#;
        assert_eq!(html_to_markdown(json), json);
    }

    #[test]
    fn caps_output_length() {
        let long = "line of text\n".repeat(MAX_OUTPUT_BYTES);
        let (out, truncated) = truncate_output(long);
        assert!(truncated);
        assert!(out.len() <= MAX_OUTPUT_BYTES);
    }

    #[test]
    fn keeps_short_output_intact() {
        let (out, truncated) = truncate_output("hello".to_string());
        assert!(!truncated);
        assert_eq!(out, "hello");
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        // Multi-byte chars straddling the cut must not panic or corrupt output.
        let long = "é".repeat(MAX_OUTPUT_BYTES);
        let (out, truncated) = truncate_output(long);
        assert!(truncated);
        assert!(out.chars().all(|c| c == 'é'));
    }

    /// Regression: the SSRF guard only understood four-part dotted-decimal
    /// literals and returned "public" for everything else, so all of these
    /// — which the OS resolver connects to without complaint — reached
    /// internal services and the cloud metadata endpoint.
    #[test]
    fn ssrf_guard_catches_alternate_ip_spellings() {
        for internal in [
            "127.0.0.1",
            "127.1",              // short form
            "127.0.1",            // 3-part
            "0x7f.0.0.1",         // hex octets
            "0x7f.1",             // hex + short
            "2130706433",         // whole 32-bit value
            "0177.0.0.1",         // octal octets
            "[::1]",              // bracketed IPv6 loopback
            "::1",                // bare IPv6 loopback
            "[::ffff:127.0.0.1]", // IPv4-mapped IPv6
            "0.0.0.0",            // this-network
            "169.254.169.254",    // AWS/GCP metadata
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1", // CGNAT
            "255.255.255.255",
        ] {
            assert!(is_private_ip(internal), "SSRF guard missed `{internal}`");
        }
    }

    #[test]
    fn ssrf_guard_does_not_block_real_public_hosts() {
        // A guard that blocks everything is as useless as one that blocks
        // nothing — it just trains the caller to route around it.
        for public in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1", // just outside 172.16/12
            "172.15.255.255",
            "11.0.0.1",
        ] {
            assert!(
                !is_private_ip(public),
                "false positive on public address `{public}`"
            );
        }
        // Real hostnames are not literals, so the literal check must not fire
        // on them; the resolve-and-check pass handles those.
        for name in ["example.com", "api.github.com"] {
            assert!(!is_private_ip(name), "false positive on `{name}`");
        }
    }

    #[test]
    fn legacy_ip_parsing_matches_the_right_addresses() {
        assert_eq!(
            parse_ip_literal("127.1"),
            Some("127.0.0.1".parse().unwrap())
        );
        assert_eq!(
            parse_ip_literal("2130706433"),
            Some("127.0.0.1".parse().unwrap())
        );
        assert_eq!(
            parse_ip_literal("0x7f.0.0.1"),
            Some("127.0.0.1".parse().unwrap())
        );
        assert_eq!(parse_ip_literal("example.com"), None);
    }
}
