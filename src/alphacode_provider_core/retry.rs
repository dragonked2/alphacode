//! Unified retry policy for provider HTTP requests and tool HTTP calls.
//!
//! This module is the single source of truth for "should we retry this
//! transient failure, and if so how long do we wait". It is used by every
//! provider runtime (Anthropic, OpenAI, Gemini, OpenRouter, Bedrock,
//! Antigravity, Copilot, Claude-CLI, Cursor) and every HTTP-using tool
//! (`webfetch`, `websearch`, `discover`, ...).
//!
//! # What it handles
//!
//! - HTTP `429 Too Many Requests`, with rate-limit-aware retry classification
//!   (the conservative rule: 429 without rate-limit words is treated as a
//!   hard fail because upstream usually means "data policy / moderation").
//! - HTTP `408`, `500`, `502`, `503`, `504`, plus 5xx surfaced through
//!   `anyhow::Error` message text.
//! - Transport-level faults: TLS teardown, connection reset, DNS hiccups,
//!   HTTP/2 `GOAWAY`/`RST_STREAM`, broken pipe, idle-pool resurrection,
//!   and the `enhance_your_calm` Cloudflare rate-limit marker. See
//!   [`crate::alphacode_provider_core::transport::is_transient_transport_error`].
//! - Server-supplied `Retry-After` header (delta-seconds or HTTP-date).
//! - Body-supplied `retry_after_seconds` / `retry_after_seconds_raw` fields
//!   in the OpenRouter-style JSON envelope.
//!
//! # What it intentionally does NOT retry
//!
//! - 4xx other than 408/409/429 (auth, not-found, bad-request).
//! - 429 whose only context is "moderation" / "data policy" — retrying
//!   just hits the same wall.
//! - Provider permanent failures (`api_error: invalid_api_key`, etc.).
//!
//! # Backoff schedule
//!
//! When no server hint is available:
//!
//! | attempt | 429 backoff | 5xx/transport backoff |
//! |---------|-------------|-----------------------|
//! | 1       | 4–6 s       | 0.8–1.2 s             |
//! | 2       | 8–12 s      | 1.6–2.4 s             |
//! | 3       | 16–24 s     | 3.2–4.8 s             |
//! | 4       | 32–48 s     | 6.4–9.6 s             |
//! | 5       | 64–96 s     | 12.8–19.2 s           |
//!
//! Server hints are preserved. Hints beyond 180 s stop automatic retries;
//! they must never be shortened to the automatic wait limit.
//!
//! # Idempotency
//!
//! [`send_with_retry`] only retries requests built from [`reqwest::Request`]
//! whose HTTP method is idempotent (`GET`, `HEAD`, `PUT`, `DELETE`,
//! `OPTIONS`, `TRACE`). `POST` is only retried when the caller has explicitly
//! opted in with [`RetryPolicy::retry_non_idempotent`]. This protects against
//! silently double-charging on retry of, e.g., a `POST /messages` request
//! that the upstream may have already started processing.
//!
//! # Logging
//!
//! Every retry attempt logs through [`crate::alphacode_base::logging`] with
//! the structured key/value pairs `(provider, url, attempt, next_delay_ms,
//! reason)`. The retry path is observable without making the loop itself
//! chatty on the happy path.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Error, anyhow};
use reqwest::header::HeaderMap;
use reqwest::{Method, Request, Response};

use crate::alphacode_provider_core::retry_after::{
    error_with_retry_after, retry_after, retry_after_from_error,
};
use crate::alphacode_provider_core::transport::{
    is_transient_transport_error, send_with_initial_response_timeout,
};

/// Maximum number of attempts (initial + retries) for a single request.
/// A short 429/5xx burst should reach the provider's recovery window before
/// the request is surfaced as failed, while remaining finite and backoff-bound.
pub const MAX_ATTEMPTS: u32 = 5;

/// Maximum consecutive attempts for provider streaming requests. Each new
/// request starts a fresh budget; HTTP tools retain their shorter policy.
pub const MAX_STREAM_ATTEMPTS: u32 = 30;

/// Maximum consecutive pre-response transport failures (DNS, TLS handshake,
/// connection refused/reset before any HTTP status arrives) in a streaming
/// retry loop. For AlphaCloud dual-route failover, consecutive connect failures
/// alternate routes (A/B/A/B...), so 20 attempts means up to 10 tries per route
/// instead of 20 hits on one dead endpoint. Other providers keep the same
/// bounded connect-failure cap.
pub const MAX_CONSECUTIVE_CONNECT_ATTEMPTS: u32 = 20;

/// Whether a lowercased error chain represents a transport/connection failure
/// that occurred before receiving any HTTP status line from the upstream.
pub(crate) fn is_pre_response_connect_failure(error_lower: &str) -> bool {
    let has_http_status = error_lower.contains("status: 4")
        || error_lower.contains("status: 5")
        || error_lower.contains("http 4")
        || error_lower.contains("http 5");
    if has_http_status {
        return false;
    }
    error_lower.contains("failed to send")
        || error_lower.contains("error sending request")
        || error_lower.contains("dns error")
        || error_lower.contains("failed to lookup address")
        || error_lower.contains("connection refused")
        || error_lower.contains("handshake")
        || error_lower.contains("tls")
        || error_lower.contains("certificate")
        || error_lower.contains("unexpected eof")
        || error_lower.contains("connect error")
}

/// Stop waiting as soon as the consumer cancels the stream. Longer retry
/// budgets must not keep issuing requests after the user has stopped a turn.
pub(crate) async fn wait_for_stream_retry<T>(
    tx: &tokio::sync::mpsc::Sender<T>,
    delay: Duration,
) -> bool {
    tokio::select! {
        biased;
        _ = tx.closed() => false,
        _ = tokio::time::sleep(delay) => true,
    }
}

/// Bound retries for streaming providers independently of ordinary HTTP tools.
pub(crate) fn stream_max_attempts() -> u32 {
    crate::config::config()
        .provider
        .stream_max_attempts
        .clamp(1, MAX_STREAM_ATTEMPTS)
}

/// Turn-level consecutive-failure recovery shares the configured streaming
/// attempt ceiling, but tracks its own failures across calls.
pub(crate) fn stream_rate_limit_retry_budget(_provider_name: &str) -> u32 {
    // Keep one configured ceiling across request-level and turn-level retry
    // paths. The default remains 30, while a lower operator setting must not
    // be silently bypassed by the special 429 continuation path.
    stream_max_attempts()
}

/// Stream runtimes attach this context when their attempt budget runs out.
pub(crate) const STREAM_RETRY_LIMIT_PREFIX: &str = "Provider request retry limit reached";

pub(crate) fn stream_retry_limit_reached(error: Error, attempts: u32) -> Error {
    error.context(format!(
        "{STREAM_RETRY_LIMIT_PREFIX} after {attempts} attempts"
    ))
}

pub(crate) fn stream_retry_exhausted(error: &str) -> bool {
    error
        .split(": ")
        .any(|cause| cause.starts_with(STREAM_RETRY_LIMIT_PREFIX))
}

/// Hard cap on a server-supplied or backoff-derived retry delay. Anything
/// larger is clamped down so a hostile upstream cannot stall a turn.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(180);

/// Base delay for non-rate-limit transient faults (5xx, transport).
/// Jittered in `0.8..1.2` and doubled per attempt.
pub const BASE_DELAY_TRANSPORT_MS: u64 = 1_000;

/// Base delay for 429 rate-limit faults. Higher than transport because
/// retrying too soon is guaranteed to fail and burns rate budget.
pub const BASE_DELAY_RATE_LIMIT_MS: u64 = 5_000;

/// Tunable policy. All fields have safe defaults — providers that want to
/// opt out of non-idempotent retries just leave `retry_non_idempotent` false.
#[derive(Clone)]
pub struct RetryPolicy {
    /// Maximum number of attempts (initial + retries). Clamped to `[1, 30]`.
    pub max_attempts: u32,
    /// Allow retrying `POST` requests. Defaults to `false`. Streaming
    /// provider requests that need to retry mid-stream should set this.
    pub retry_non_idempotent: bool,
    /// Initial-response timeout applied to each attempt. The legacy
    /// `send_with_initial_response_timeout` uses this. A reasonable default
    /// for LLM streaming is 30 s; tight HTTP APIs may want 10 s.
    pub initial_response_timeout: Duration,
    /// Optional callback invoked once per scheduled retry. Useful for TUI
    /// status updates ("retrying in 12s (attempt 2/5)") or telemetry.
    pub on_retry: Option<std::sync::Arc<dyn Fn(RetryEvent) + Send + Sync>>,
}

impl std::fmt::Debug for RetryPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RetryPolicy")
            .field("max_attempts", &self.max_attempts)
            .field("retry_non_idempotent", &self.retry_non_idempotent)
            .field("initial_response_timeout", &self.initial_response_timeout)
            .field("on_retry", &self.on_retry.as_ref().map(|_| "<callback>"))
            .finish()
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: MAX_ATTEMPTS,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(30),
            on_retry: None,
        }
    }
}

impl RetryPolicy {
    /// Conservative policy for HTTP API tools (webfetch / websearch /
    /// discover). GET-only, 3 attempts total.
    pub fn for_http_tools() -> Self {
        Self {
            max_attempts: 3,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(15),
            on_retry: None,
        }
    }

    /// Provider-streaming policy: configured attempts (30 by default), treats `POST` as retryable
    /// because every shipped provider supports either resuming from a
    /// `previous_*_id` or replaying the same body twice. Strict callers
    /// should pass `retry_non_idempotent = false`.
    pub fn for_streaming() -> Self {
        Self {
            max_attempts: stream_max_attempts(),
            retry_non_idempotent: true,
            initial_response_timeout: Duration::from_secs(30),
            on_retry: None,
        }
    }

    /// Attach a retry callback (used by TUI status bar / telemetry).
    pub fn with_on_retry(mut self, cb: std::sync::Arc<dyn Fn(RetryEvent) + Send + Sync>) -> Self {
        self.on_retry = Some(cb);
        self
    }

    fn attempts(&self) -> u32 {
        self.max_attempts.clamp(1, MAX_STREAM_ATTEMPTS)
    }

    fn is_idempotent(&self, method: &Method) -> bool {
        method_idempotent(method) || self.retry_non_idempotent
    }
}

/// Information passed to the `on_retry` callback.
#[derive(Debug, Clone)]
pub struct RetryEvent {
    pub provider: String,
    pub url: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub next_delay: Duration,
    pub reason: RetryReason,
}

/// Classification of why we are retrying. Stable across calls so consumers
/// can chart it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetryReason {
    RateLimited,
    ServerError,
    #[default]
    TransportFault,
    ServerHint,
}

impl fmt::Display for RetryReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            RetryReason::RateLimited => "rate-limited",
            RetryReason::ServerError => "server error",
            RetryReason::TransportFault => "transport fault",
            RetryReason::ServerHint => "server hint",
        };
        formatter.write_str(label)
    }
}

/// Extract an explicit HTTP status code embedded in an error string
/// as `status: NNN`, `"status":NNN`, or in a provider's
/// `HTTP NNN` / `API error NNN` error. Matching is
/// case-insensitive and bounded by non-digit boundaries so model
/// versions like "gpt-5" do not register as status codes.
pub fn embedded_http_status(error_str: &str) -> Option<u16> {
    let lower = error_str.to_ascii_lowercase();
    for needle in ["status:", "\"status\":", "http ", "api error "] {
        for (start, _) in lower.match_indices(needle) {
            let after = lower[start + needle.len()..].trim_start();
            if let Some(digits) = after.get(..3)
                && !after.as_bytes().get(3).is_some_and(u8::is_ascii_digit)
                && let Ok(code) = digits.parse::<u16>()
                && (100..600).contains(&code)
            {
                return Some(code);
            }
        }
    }
    None
}

/// Inspect a textual error and decide whether it represents a retryable
/// transient fault.
pub fn is_retryable_message(error_str: &str) -> bool {
    // An explicit non-retryable 4xx status means the server rejected
    // this exact request (bad request, auth, not found, ...). Check it
    // before the generic needles: every OpenAI-compatible error format
    // embeds both "chat request failed" and a "timeout: Ns" diagnostic
    // line, which the needles below would otherwise misread as a
    // transient fault — turning a permanent 400 into a retry loop that
    // also shows "Network appears offline".
    if let Some(code) = embedded_http_status(error_str)
        && (400..500).contains(&code)
        && !matches!(code, 408 | 409 | 429)
    {
        return false;
    }

    // The pre-flight context guard fails fast before the request is
    // sent; the identical request can never succeed until the prompt
    // shrinks or the server context grows, so it is never transient
    // even though its diagnostic line embeds "timeout: Ns".
    if error_str
        .to_ascii_lowercase()
        .contains("request exceeds context")
    {
        return false;
    }

    let lower = error_str.to_ascii_lowercase();
    if is_hard_quota_error(&lower) {
        return false;
    }
    if is_transient_transport_error(&lower) {
        return true;
    }
    if contains_429_with_rate_limit(&lower) {
        return true;
    }
    for needle in [
        "500 internal server error",
        "502 bad gateway",
        "503 service unavailable",
        "504 gateway timeout",
        "model overloaded",
        "please try again shortly",
        "temporarily unavailable",
        "service unavailable",
        "overloaded",
        "server is busy",
        "server too busy",
        "server overload",
        "capacity exceeded",
        "try again later",
        "internal server error",
        "bad gateway",
        "gateway timeout",
        "service temporarily unavailable",
        "service temporarily overloaded",
        "currently handling high load",
        "request failed", // generic server-side failure
        // Upstream provider forwarding errors (Nvidia, OpenRouter, etc.)
        "upstream error",
        "upstream temporarily",
        "upstream overloaded",
        "upstream unavailable",
        "upstream timeout",
        "upstream provider",
        "provider temporarily",
        "provider overloaded",
        "provider unavailable",
        "api temporarily",
        "api overloaded",
        "api unavailable",
        "request timeout",
        "deadline exceeded",
        "resource exhausted",
        "quota exceeded",
        "too many concurrent",
        "concurrent request",
        "busy",
        "temporary failure",
        "transient error",
        "try again",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }
    false
}

/// Account quota responses that require an external reset or more credit.
pub(crate) fn is_hard_quota_error(lower: &str) -> bool {
    [
        "insufficient_quota",
        "billing_hard_limit_reached",
        "credit_balance_too_low",
        "usage_limit_reached",
    ]
    .iter()
    .any(|code| lower.contains(code))
}

fn contains_429_with_rate_limit(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut found_429 = false;
    for (start, _) in lower.match_indices("429") {
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let end = start + 3;
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        if before_ok && after_ok {
            found_429 = true;
            break;
        }
    }
    if !found_429 {
        return false;
    }
    lower.contains("rate limit")
        || lower.contains("rate-limit")
        || lower.contains("rate_limited")
        || lower.contains("too many requests")
        || lower.contains("temporarily rate-limited")
        || lower.contains("retry shortly")
        || lower.contains("retry-after")
        || lower.contains("retry_after")
        || lower.contains("rate limits")
        || lower.contains("ratelimit")
        || lower.contains("throttl")
        || lower.contains("quota exceeded")
}

/// Pull a server hint from an `anyhow::Error` chain.
pub fn server_hint_from_error(error: &Error) -> Option<Duration> {
    retry_after_from_error(error)
}

/// Compute the backoff for the next attempt.
pub fn backoff_for(reason: RetryReason, attempt: u32, server_hint: Option<Duration>) -> Duration {
    if let Some(hint) = server_hint {
        return hint;
    }
    let base_ms = match reason {
        RetryReason::RateLimited | RetryReason::ServerHint => BASE_DELAY_RATE_LIMIT_MS,
        RetryReason::ServerError | RetryReason::TransportFault => BASE_DELAY_TRANSPORT_MS,
    };
    let shift = attempt.min(5);
    let scaled = base_ms.saturating_mul(1u64 << shift);
    let cap_ms = MAX_RETRY_DELAY.as_millis() as u64;
    let scaled = scaled.min(cap_ms);
    let jitter = jitter_factor();
    let jittered = ((scaled as f64) * jitter) as u64;
    let jittered = jittered.max(base_ms).min(cap_ms);
    Duration::from_millis(jittered)
}

fn jitter_factor() -> f64 {
    let nanos = STATIC_COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    let bucket = (nanos.wrapping_mul(2_654_435_761) ^ (nanos >> 16)) as u64;
    let unit = ((bucket % 10_000) as f64) / 10_000.0;
    0.8 + unit * 0.4
}

static STATIC_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A tagged error returned when retries are exhausted.
#[derive(Debug)]
pub struct RetryExhausted {
    pub attempts: u32,
    pub last_status: Option<u16>,
    pub last_message: String,
    pub last_server_hint: Option<Duration>,
    pub source: Error,
}

impl fmt::Display for RetryExhausted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "request failed after {} attempt(s): {}",
            self.attempts, self.last_message
        )?;
        if let Some(status) = self.last_status {
            write!(formatter, " (status {status})")?;
        }
        Ok(())
    }
}

impl std::error::Error for RetryExhausted {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Wrap a [`RetryExhausted`] in an [`anyhow::Error`] so it can flow through
/// the existing error chains. Equivalent to `anyhow::Error::new(exhausted)`
/// but spelled out so the call site is searchable.
pub fn into_anyhow(exhausted: RetryExhausted) -> Error {
    Error::new(exhausted)
}

fn method_idempotent(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::PUT | Method::DELETE | Method::OPTIONS | Method::TRACE
    )
}

/// Send a request, applying [`RetryPolicy`].
///
/// Note: `reqwest::Body::try_clone` is private in 0.12, so callers that want
/// to retry non-trivial bodies should use [`send_builder_with_retry`]
/// (which clones the builder before each send) rather than this function.
/// This entry point is appropriate for GET/HEAD-style requests with no
/// body, or for already-buffered body types.
pub async fn send_with_retry(
    client: &reqwest::Client,
    request: Request,
    policy: &RetryPolicy,
    label: &str,
) -> Result<Response, Error> {
    send_with_retry_impl(client, request, policy, label, false).await
}

pub(crate) async fn send_webfetch_with_retry(
    client: &reqwest::Client,
    request: Request,
    policy: &RetryPolicy,
) -> Result<Response, Error> {
    send_with_retry_impl(client, request, policy, "webfetch", true).await
}

async fn send_with_retry_impl(
    client: &reqwest::Client,
    request: Request,
    policy: &RetryPolicy,
    label: &str,
    preserve_http_response: bool,
) -> Result<Response, Error> {
    let method = request.method().clone();
    let url = request.url().to_string();
    let idempotent = policy.is_idempotent(&method);

    // For requests without a body, or whose body is already a Bytes buffer,
    // we can replay on retry by re-cloning the bytes. Streaming bodies
    // (chunked) cannot be replayed — for those, set `retry_non_idempotent =
    // false` and the loop will not retry past the first attempt.
    let replay_bytes: Option<bytes::Bytes> = request
        .body()
        .and_then(|body| body.as_bytes())
        .map(bytes::Bytes::copy_from_slice);

    let mut state = LoopState::default();

    for attempt in 0..policy.attempts() {
        if request.body().is_some() && replay_bytes.is_none() && attempt > 0 {
            // Streaming body, can't replay; bail after the first try.
            break;
        }
        if attempt > 0 {
            let delay = backoff_for(state.reason, attempt - 1, state.hint);
            log_retry(label, &url, attempt, state.reason_str(), delay);
            if let Some(cb) = policy.on_retry.as_ref() {
                cb(RetryEvent {
                    provider: label.to_string(),
                    url: url.clone(),
                    attempt: attempt + 1,
                    max_attempts: policy.attempts(),
                    next_delay: delay,
                    reason: state.reason,
                });
            }
            tokio::time::sleep(delay).await;
        }

        // Re-parse the URL on every attempt. `reqwest::Url::parse` only
        // fails on malformed input, and the source URL came out of a valid
        // `Request` — so this is an internal invariant. If the invariant
        // is ever broken we want a clean error rather than a process abort.
        let parsed_url = reqwest::Url::parse(&url).map_err(|err| {
            anyhow::anyhow!("internal: stored URL '{url}' failed to parse: {err}")
        })?;
        let builder = client.request(method.clone(), parsed_url);
        let builder = apply_headers(builder, request.headers());
        let builder = match replay_bytes.as_ref() {
            Some(bytes) => builder.body(bytes.clone()),
            None => builder,
        };

        let send = send_with_initial_response_timeout(builder, policy.initial_response_timeout);
        // These tool callers share provider pacing/retry mechanics, but their
        // target-site traffic must not inflate the provider request ledger.
        let send_result = if matches!(label, "webfetch" | "websearch" | "scrapling") {
            super::request_audit::suppress(send).await
        } else {
            send.await
        };

        match send_result {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    return Ok(response);
                }

                let parsed_hint = retry_after(response.headers());

                let code = status.as_u16();
                let reason = if code == 429 {
                    Some(RetryReason::RateLimited)
                } else if status.is_server_error() || code == 408 || code == 409 {
                    Some(RetryReason::ServerError)
                } else {
                    None
                };

                // Webfetch handles guarded redirects and terminal HTTP statuses
                // itself. Keep the original response for those cases.
                if preserve_http_response && (reason.is_none() || !idempotent) {
                    return Ok(response);
                }

                // Capped like every other error-body read (W-08
                // residual): an endpoint that answers an error status
                // with an endless body must not be buffered whole just
                // to build the retry error message.
                let body_text = super::read_body_capped_text(response, super::MAX_ERROR_BODY_BYTES)
                    .await
                    .unwrap_or_else(|_| String::from("<unreadable body>"));
                let combined = format!("HTTP {status}: {body_text}");
                let response_error = error_with_retry_after(combined.clone(), parsed_hint);
                let next_delay = retry_after_from_error(&response_error);
                let response_error = if preserve_http_response {
                    response_error.context(status)
                } else {
                    response_error
                };

                if next_delay.is_some_and(|hint| hint > super::retry_after::MAX_AUTOMATIC_WAIT) {
                    return Err(response_error);
                }

                let Some(reason) = reason else {
                    return Err(response_error.context(format!("request to {url} failed")));
                };

                // Conservative 429 check using the status code plus the body.
                // Use the numeric `code` (not `status`, whose reason phrase
                // "Too Many Requests" would make every 429 look rate-limited
                // and defeat the moderation guard below).
                if matches!(reason, RetryReason::RateLimited) && {
                    let lower = format!("HTTP {code}: {body_text}").to_ascii_lowercase();
                    is_hard_quota_error(&lower) || !contains_429_with_rate_limit(&lower)
                } {
                    return Err(response_error
                        .context(format!("request to {url} failed (non-rate-limit 429)")));
                }

                state.reason = reason;
                state.last_status = Some(code);
                state.last_message = combined;
                state.hint = next_delay;
                if !idempotent {
                    return Err(response_error).context(format!(
                        "non-idempotent request to {url} failed; not retrying"
                    ));
                }
                state.last_error = Some(response_error);
                continue;
            }
            Err(send_err) => {
                if super::retry_after::requires_manual_retry(&send_err) {
                    return Err(send_err);
                }
                let message = format!("{send_err:#}");
                state.last_message = message.clone();
                state.last_status = None;
                state.hint = None;
                if is_retryable_message(&message) && idempotent {
                    state.reason = RetryReason::TransportFault;
                    state.last_error = Some(send_err);
                    continue;
                }
                return Err(send_err).context(format!("transport error talking to {url}"));
            }
        }
    }

    let attempts = policy.attempts();
    let final_err = state
        .last_error
        .unwrap_or_else(|| anyhow!("{}", state.last_message));
    Err(Error::new(RetryExhausted {
        attempts,
        last_status: state.last_status,
        last_message: state.last_message.clone(),
        last_server_hint: state.hint,
        source: final_err,
    }))
}

/// Builder-driven convenience wrapper.
pub async fn send_builder_with_retry(
    client: &reqwest::Client,
    builder: reqwest::RequestBuilder,
    policy: &RetryPolicy,
    label: &str,
) -> Result<Response, Error> {
    let request = builder.build().context("failed to build HTTP request")?;
    send_with_retry(client, request, policy, label).await
}

#[derive(Default)]
struct LoopState {
    reason: RetryReason,
    last_status: Option<u16>,
    last_message: String,
    hint: Option<Duration>,
    last_error: Option<Error>,
}

impl LoopState {
    fn reason_str(&self) -> &'static str {
        match self.reason {
            RetryReason::RateLimited => "rate-limited",
            RetryReason::ServerError => "server error",
            RetryReason::TransportFault => "transport fault",
            RetryReason::ServerHint => "server hint",
        }
    }
}

fn apply_headers(builder: reqwest::RequestBuilder, headers: &HeaderMap) -> reqwest::RequestBuilder {
    let mut builder = builder;
    for (key, value) in headers.iter() {
        builder = builder.header(key, value);
    }
    builder
}

fn log_retry(provider: &str, url: &str, attempt: u32, reason: &str, delay: Duration) {
    let url = retry_log_url(url);
    crate::alphacode_base::logging::warn(&format!(
        "[retry] {provider} {url}: attempt {attempt} after {delay:?} ({reason})"
    ));
}

/// Endpoint identity is useful for retries; credentials and OAuth/query
/// payloads must never be copied into the retry log.
fn retry_log_url(value: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(value) else {
        return "<invalid URL>".into();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}

#[allow(dead_code)]
fn _ensure_legacy_retry_after_used() {
    // Touch the legacy symbol so the import survives even when only the
    // new retry.rs code path is exercised in a given build.
    let _ = error_with_retry_after("noop".into(), None);
}

/// Build a `RetryPolicy` whose `on_retry` callback pushes a TUI toast.
///
/// Best-effort: the toast helper is a no-op in headless contexts, so this
/// is safe to use in any process that links `alphacode_tui`. The toast
/// disappears at the moment the retry actually fires (TTL == ETA) so the
/// user sees the retry countdown in real time.
pub fn policy_with_tui_toast(base: RetryPolicy) -> RetryPolicy {
    use std::sync::Arc;
    let cb: Arc<dyn Fn(RetryEvent) + Send + Sync> = Arc::new(|event: RetryEvent| {
        let secs = event.next_delay.as_secs();
        match event.reason {
            RetryReason::RateLimited => {
                crate::alphacode_tui::tui::ui_error_toast::push_rate_limit(
                    &event.provider,
                    event.attempt,
                    event.max_attempts,
                    secs,
                );
            }
            // We don't have the actual HTTP status here, so we pass 0 and
            // the toast helper renders a generic "transient" line.
            _ => {
                crate::alphacode_tui::tui::ui_error_toast::push_server_error(
                    &event.provider,
                    0,
                    Some(secs),
                );
            }
        }
    });
    base.with_on_retry(cb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stream_cancellation_interrupts_retry_backoff() {
        let (tx, rx) = tokio::sync::mpsc::channel::<()>(1);
        let waiting = wait_for_stream_retry(&tx, Duration::from_secs(180));
        let cancel = async {
            tokio::task::yield_now().await;
            drop(rx);
        };
        let (retry, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(waiting, cancel)
        })
        .await
        .expect("cancelled stream must not wait for backoff");
        assert!(!retry);
    }

    #[test]
    fn streaming_budget_supports_thirty_without_expanding_http_tool_defaults() {
        assert_eq!(
            crate::alphacode_config_types::ProviderConfig::default().stream_max_attempts,
            30
        );
        let mut policy = RetryPolicy {
            max_attempts: 30,
            ..RetryPolicy::default()
        };
        assert_eq!(policy.attempts(), 30);
        policy.max_attempts = u32::MAX;
        assert_eq!(policy.attempts(), 30);
        policy.max_attempts = 0;
        assert_eq!(policy.attempts(), 1);
        assert_eq!(RetryPolicy::for_http_tools().attempts(), 3);
    }

    #[test]
    fn retry_logs_keep_endpoint_without_url_credentials_or_payloads() {
        assert_eq!(
            retry_log_url(
                "https://user:fixture-password@example.test:8443/v1/chat?api_key=fixture-key#fixture-token"
            ),
            "https://example.test:8443/v1/chat"
        );
        assert_eq!(retry_log_url("not-a-url fixture-secret"), "<invalid URL>");
        assert_eq!(
            retry_log_url("http://[::1]:1234/v1"),
            "http://[::1]:1234/v1"
        );
    }
    use reqwest::header::HeaderValue;

    #[test]
    fn classify_idempotent_methods() {
        for m in [
            Method::GET,
            Method::HEAD,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
            Method::TRACE,
        ] {
            assert!(method_idempotent(&m));
        }
        assert!(!method_idempotent(&Method::POST));
    }

    #[test]
    fn conservative_429_classifier() {
        assert!(contains_429_with_rate_limit(
            "status: 429 too many requests"
        ));
        assert!(contains_429_with_rate_limit(
            "status: 429 rate limit exceeded"
        ));
        assert!(contains_429_with_rate_limit("status: 429 throttled"));
        assert!(!contains_429_with_rate_limit("status: 429 moderation hit"));
        assert!(!contains_429_with_rate_limit("status: 5000 bad request"));
    }

    #[test]
    fn retryable_message_recognises_5xx() {
        for s in [
            "status: 500 internal server error",
            "status: 502 bad gateway",
            "status: 503 service unavailable",
            "status: 504 gateway timeout",
            "anthropic: model overloaded",
            "please try again shortly",
        ] {
            assert!(is_retryable_message(s), "{s} should retry");
        }
    }

    #[test]
    fn retryable_message_ignores_non_retriable_4xx() {
        for s in [
            "status: 400 bad request",
            "status: 401 unauthorized",
            "status: 403 forbidden",
            "status: 404 not found",
            "status: 422 unprocessable",
        ] {
            assert!(!is_retryable_message(s), "{s} should NOT retry");
        }
    }

    #[test]
    fn retryable_message_ignores_4xx_embedded_in_formatted_provider_errors() {
        // The OpenAI-compatible error format embeds both
        // "chat request failed" and a "timeout: Ns" diagnostic
        // line, which the generic needles would otherwise match.
        let err = "openai-compatible chat request failed\n  endpoint: \
            http://localhost:11434/v1/chat/completions\n  model: \
            qwen3-coder:latest\n  auth: openai_compat_api_key\n  mode: \
            streaming\n  context_estimate: ~24936 tokens\n  timeout: \
            600s\n  status: 400 bad request\n  response: \
            {\"error\":{\"message\":\"request (34014 tokens) exceeds \
            the available context size (4096 tokens)\"}}";
        assert!(!is_retryable_message(err), "400 must not retry");
        assert!(
            !is_retryable_message("status: 401 unauthorized, retry later"),
            "401 must not retry even with retry language"
        );
    }

    #[test]
    fn retryable_message_still_retries_408_429_and_5xx() {
        for s in [
            "status: 408 request timeout",
            "status: 429 too many requests",
            "status: 429 rate limit exceeded",
            "status: 500 internal server error",
            "status: 503 service unavailable",
        ] {
            assert!(is_retryable_message(s), "{s} should retry");
        }
    }

    #[test]
    fn ambiguous_4xx_codes_are_left_to_the_existing_needle_list() {
        // The 4xx guard deliberately excludes 408/409/429 so their fate is
        // still decided by the pre-existing needles below it, exactly as
        // before the guard existed. That keeps this change scoped to the
        // hard-fail codes it targets and does not silently redefine 409.
        // A bare 409 has never matched a needle (the status-based
        // `send_with_retry` loop is what retries it), and it must stay that
        // way; a 409 that *does* carry retry language still retries.
        assert!(!is_retryable_message("status: 409 conflict"));
        assert!(is_retryable_message(
            "status: 409 conflict, please try again shortly"
        ));
    }

    #[test]
    fn pre_flight_context_guard_failure_is_not_retryable() {
        let err = "OpenAI-compatible request exceeds context\n  \
            endpoint: http://127.0.0.1:8080/v1/chat/completions\n  \
            model: alpha\n  mode: streaming\n  context_estimate: \
            ~11934 prompt tokens + ~2048 reserved output = ~13982 \
            tokens\n  context_window: 8192 tokens\n  timeout: 600s\n  \
            Hint: compact the session (/compact)";
        assert!(!is_retryable_message(err));
    }

    #[test]
    fn embedded_http_status_parses_bounded_codes() {
        assert_eq!(embedded_http_status("status: 400 bad request"), Some(400));
        assert_eq!(embedded_http_status("\"status\":404"), Some(404));
        assert_eq!(embedded_http_status("STATUS: 503"), Some(503));
        assert_eq!(embedded_http_status("Gemini failed: HTTP 429"), Some(429));
        assert_eq!(embedded_http_status("OpenAI API error 400"), Some(400));
        assert_eq!(embedded_http_status("HTTP 5000"), None);
        // Model versions must not register as statuses.
        assert_eq!(embedded_http_status("model gpt-5.2 failed"), None);
        assert_eq!(embedded_http_status("you have 1200 tokens"), None);
    }

    #[test]
    fn retryable_message_recognises_transport_faults() {
        for s in [
            "connection reset by peer",
            "broken pipe",
            "tls handshake eof",
            "enhance_your_calm",
            "unexpected eof",
        ] {
            assert!(is_retryable_message(s), "{s} should retry");
        }
    }

    #[test]
    fn backoff_respects_server_hint() {
        let delay = backoff_for(RetryReason::RateLimited, 2, Some(Duration::from_secs(42)));
        assert_eq!(delay, Duration::from_secs(42));
    }

    #[test]
    fn backoff_caps_at_max() {
        let delay = backoff_for(RetryReason::RateLimited, 8, None);
        assert!(delay <= MAX_RETRY_DELAY, "got {delay:?}");
    }

    #[test]
    fn backoff_is_monotonic_per_reason() {
        let mut last = Duration::ZERO;
        for attempt in 0..5 {
            let d = backoff_for(RetryReason::TransportFault, attempt, None);
            assert!(
                d >= last,
                "backoff must not decrease: attempt {attempt}: {d:?} < {last:?}"
            );
            last = d;
        }
    }

    #[test]
    fn server_hint_from_error_recovers_retry_after() {
        use reqwest::header::{HeaderMap, RETRY_AFTER};
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("11"));
        let parsed = retry_after(&headers).unwrap();
        let err = error_with_retry_after("rate limited".into(), Some(parsed));
        let recovered = server_hint_from_error(&err).unwrap();
        let secs = recovered.as_secs();
        assert!(secs <= 11, "got {secs}");
    }

    #[test]
    fn header_retry_after_parses_delta() {
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_static("3"));
        let parsed = retry_after(&headers).unwrap();
        let secs = parsed.remaining().as_secs();
        assert!(secs <= 3, "got {secs}");
    }

    // ── End-to-end retry tests against a one-shot TCP server ─────────────
    //
    // These cover the loop as a whole: server classification, body drain,
    // delay computation, exhaustion, and idempotency. They use a tiny
    // hand-rolled HTTP/1.1 server so we don't need to mock reqwest.

    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Bind a localhost port that returns the supplied HTTP response for any
    /// request and counts how many times a client has connected.
    fn one_shot_server(
        response: Vec<u8>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicU32>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter_clone = counter.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                stream.write_all(&response).expect("write response");
                stream.flush().ok();
            }
        });
        (format!("http://{addr}/"), counter)
    }

    fn http_response(status: u16, status_text: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} {status_text}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn http_response_with_retry_after(
        status: u16,
        status_text: &str,
        body: &str,
        retry_after_secs: u64,
    ) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} {status_text}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nretry-after: {retry_after_secs}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn retries_on_429_with_rate_limit_words() {
        // First 2 responses: 429 with rate-limit body. Third response: 200.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter_clone = counter.clone();
        let server = std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = if idx < 2 {
                    http_response(
                        429,
                        "Too Many Requests",
                        "rate limit exceeded, try again shortly",
                    )
                } else {
                    http_response(200, "OK", "ok")
                };
                stream.write_all(&response).expect("write");
                stream.flush().ok();
            }
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let policy = RetryPolicy {
            max_attempts: 5,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: None,
        };
        let response = send_with_retry(&client, request, &policy, "test")
            .await
            .expect("should succeed after retries");
        assert_eq!(response.status().as_u16(), 200);
        assert!(counter.load(std::sync::atomic::Ordering::SeqCst) >= 3);
        drop(server);
    }

    #[tokio::test]
    async fn does_not_retry_429_without_rate_limit_words() {
        // 429 with moderation body — must NOT retry, must surface the error.
        let (url, counter) = one_shot_server(http_response(
            429,
            "Too Many Requests",
            "request was rejected by moderation policy",
        ));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let policy = RetryPolicy {
            max_attempts: 5,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: None,
        };
        let err = send_with_retry(&client, request, &policy, "test")
            .await
            .expect_err("should not retry a moderation 429");
        assert!(err.to_string().contains("429"));
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn quota_429_sends_one_request_even_with_rate_limit_words() {
        let body = r#"{"error":{"code":"insufficient_quota","message":"API quota exceeded"}}"#;
        assert!(!is_retryable_message(&format!(
            "status: 429 Too Many Requests\n{body}"
        )));
        let (url, counter) = one_shot_server(http_response(429, "Too Many Requests", body));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.get(&url).build().unwrap();
        let result = send_with_retry(&client, request, &RetryPolicy::default(), "test").await;
        assert!(result.unwrap_err().to_string().contains("429"));
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn body_retry_after_prevents_resending_during_a_long_cooldown() {
        let body = r#"{"error":"rate limit exceeded","retry_after_seconds":3541}"#;
        let (url, counter) = one_shot_server(http_response(429, "Too Many Requests", body));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.get(&url).build().unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            send_with_retry(&client, request, &RetryPolicy::default(), "test"),
        )
        .await
        .expect("long provider cooldown should surface immediately");
        let error = result.unwrap_err();
        assert!(server_hint_from_error(&error).unwrap() > Duration::from_secs(3500));
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retries_on_500_then_succeeds() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter_clone = counter.clone();
        let server = std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = if idx == 0 {
                    http_response(503, "Service Unavailable", "server overloaded, try later")
                } else {
                    http_response(200, "OK", "recovered")
                };
                stream.write_all(&response).expect("write");
                stream.flush().ok();
            }
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let policy = RetryPolicy {
            max_attempts: 5,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: None,
        };
        let response = send_with_retry(&client, request, &policy, "test")
            .await
            .expect("should succeed after one 503");
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 2);
        drop(server);
    }

    #[tokio::test]
    async fn exhausts_budget_on_persistent_500() {
        // Always returns 500. We should give up after exactly max_attempts.
        let (url, counter) = one_shot_server(http_response(500, "Internal Server Error", "boom"));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let policy = RetryPolicy {
            max_attempts: 3,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: None,
        };
        let err = send_with_retry(&client, request, &policy, "test")
            .await
            .expect_err("should give up");
        let msg = err.to_string();
        assert!(
            msg.contains("after 3 attempt"),
            "exhaustion message should mention attempt count, got: {msg}"
        );
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn honours_retry_after_header() {
        // Server returns 429 + Retry-After: 1 — the loop should sleep ~1s
        // before the next attempt. We verify the second attempt happens at
        // least 800ms after the first.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter_clone = counter.clone();
        let server = std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = if idx == 0 {
                    http_response_with_retry_after(
                        429,
                        "Too Many Requests",
                        "rate limit, retry later",
                        1,
                    )
                } else {
                    http_response(200, "OK", "ok")
                };
                stream.write_all(&response).expect("write");
                stream.flush().ok();
            }
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let policy = RetryPolicy {
            max_attempts: 3,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: None,
        };
        let started = std::time::Instant::now();
        let _ = send_with_retry(&client, request, &policy, "test")
            .await
            .expect("should succeed");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(800),
            "expected Retry-After: 1 to drive at least 800ms of delay, got {elapsed:?}"
        );
        drop(server);
    }

    #[tokio::test]
    async fn on_retry_callback_fires_for_each_attempt() {
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().enumerate() {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let response = if idx < 2 {
                    http_response(429, "Too Many Requests", "rate limit, try again shortly")
                } else {
                    http_response(200, "OK", "ok")
                };
                stream.write_all(&response).expect("write");
                stream.flush().ok();
            }
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let request = client.get(&url).build().unwrap();
        let events: Arc<Mutex<Vec<RetryEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();
        let cb: Arc<dyn Fn(RetryEvent) + Send + Sync> = Arc::new(move |event: RetryEvent| {
            events_clone.lock().unwrap().push(event);
        });
        let policy = RetryPolicy {
            max_attempts: 5,
            retry_non_idempotent: false,
            initial_response_timeout: Duration::from_secs(2),
            on_retry: Some(cb),
        };
        let _ = send_with_retry(&client, request, &policy, "test")
            .await
            .expect("should succeed");
        let got = events.lock().unwrap();
        assert_eq!(
            got.len(),
            2,
            "callback should fire twice (attempts 2 and 3)"
        );
        assert_eq!(got[0].reason, RetryReason::RateLimited);
        assert_eq!(got[1].reason, RetryReason::RateLimited);
        drop(server);
    }
}
