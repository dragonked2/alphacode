//! Wire transport.
use super::*;

/// Public project website advertised in request metadata and user-facing help.
pub const ALPHACODE_HOMEPAGE: &str = "https://alphacli.github.io/";

/// Canonical User-Agent for generic outbound Alphacode HTTP requests.
pub const ALPHACODE_USER_AGENT: &str = concat!(
    "Alphacode/",
    env!("CARGO_PKG_VERSION"),
    " (+https://alphacli.github.io/)"
);

/// Add Alphacode attribution to a protocol-compatible or browser-like User-Agent.
///
/// Some APIs and test tools need a particular base identity. Keep that identity
/// first, then make Alphacode's version and homepage visible to the server.
pub fn with_alphacode_brand(base_user_agent: &str) -> String {
    if base_user_agent.contains("Alphacode/") && base_user_agent.contains(ALPHACODE_HOMEPAGE) {
        return base_user_agent.to_string();
    }
    format!("{base_user_agent} {}", ALPHACODE_USER_AGENT)
}

/// Read an HTTP error body without hiding failures behind an empty string.
///
/// This is useful after a non-success status when the response is about to be
/// converted into an error. If reading the body itself fails, the returned text
/// preserves that failure so callers can include it in their error message.
/// Default cap for [`read_body_capped`] error-body reads (1 MiB).
pub const MAX_ERROR_BODY_BYTES: usize = 1024 * 1024;

/// Default cap for [`read_body_capped`] non-streaming response reads (32 MiB).
pub const MAX_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Read a non-streaming response body with a hard size cap.
///
/// Unlike `Response::text()` / `Response::bytes()`, this never buffers an
/// unbounded body: a `Content-Length` larger than `max_bytes` is rejected up
/// front, and chunked bodies are aborted as soon as the accumulated bytes
/// would exceed `max_bytes`. Use this for every non-streaming read where the
/// peer controls the body size; streaming (SSE) callers keep their own
/// incremental handling and must not use this helper.
/// Reads allow up to 60 seconds without a body chunk and five minutes total.
/// These deadlines apply only to this non-streaming helper, never SSE.
pub async fn read_body_capped(response: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    read_body_capped_with_timeouts(
        response,
        max_bytes,
        Duration::from_secs(60),
        Duration::from_secs(300),
    )
    .await
}

async fn read_body_capped_with_timeouts(
    mut response: reqwest::Response,
    max_bytes: usize,
    idle_timeout: Duration,
    total_timeout: Duration,
) -> Result<Vec<u8>> {
    if let Some(declared) = response.content_length()
        && declared > max_bytes as u64
    {
        anyhow::bail!("response body of {declared} bytes exceeds the {max_bytes}-byte limit");
    }
    let initial_capacity = response
        .content_length()
        .unwrap_or(0)
        .min(max_bytes as u64)
        .min(64 * 1024) as usize;
    let mut collected = Vec::with_capacity(initial_capacity);
    let deadline = tokio::time::Instant::now() + total_timeout;
    loop {
        let idle_deadline = tokio::time::Instant::now() + idle_timeout;
        let chunk =
            match tokio::time::timeout_at(deadline.min(idle_deadline), response.chunk()).await {
                Ok(chunk) => chunk?,
                Err(_) => anyhow::bail!(
                    "response body read timed out ({}s idle / {}s total limit)",
                    idle_timeout.as_secs(),
                    total_timeout.as_secs()
                ),
            };
        let Some(chunk) = chunk else {
            break;
        };
        if collected.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("response body exceeds the {max_bytes}-byte limit");
        }
        collected.extend_from_slice(&chunk);
    }
    Ok(collected)
}

/// [`read_body_capped`] decoded as text (lossy UTF-8, matching the tolerance
/// of the `text()` reads this replaces for error/catalog bodies).
pub async fn read_body_capped_text(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<String> {
    let bytes = read_body_capped(response, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn http_error_body(response: reqwest::Response, context: &str) -> String {
    match read_body_capped_text(response, MAX_ERROR_BODY_BYTES).await {
        Ok(body) => body,
        Err(err) => format!("<failed to read {context} response body: {err}>"),
    }
}

/// Maximum bytes a provider SSE runtime may hold for one *incomplete*
/// event (data received but not yet terminated by an event/line delimiter).
///
/// A delimiter-free trickle from any endpoint — hostile or merely broken —
/// otherwise grows the reassembly buffer until the client runs out of
/// memory (audit W-01). Complete events are consumed as they arrive, so a
/// legitimate stream never accumulates anywhere near this much incomplete
/// data; 4 MiB is generous headroom for a single oversized event while
/// still bounding worst-case memory per stream.
pub const MAX_SSE_INCOMPLETE_BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Maximum malformed SSE events a lenient runtime tolerates on one stream
/// before bailing (audit W-22). Dropping a rare garbled event is fine;
/// silently dropping an unbounded run of them hides a broken endpoint and
/// can spin forever on garbage.
pub const MAX_MALFORMED_SSE_EVENTS: usize = 100;

/// Append one decoded chunk to an SSE reassembly `buffer`, failing when the
/// buffered (not yet consumed) data exceeds
/// [`MAX_SSE_INCOMPLETE_BUFFER_BYTES`]. For runtimes whose buffer is fully
/// drained of complete events on every iteration, `buffer.len()` *is* the
/// incomplete length; offset-based runtimes should call
/// [`ensure_sse_incomplete_within_cap`] with `buffer.len() - consumed`
/// after draining instead.
pub fn append_sse_chunk(buffer: &mut String, chunk: &str) -> Result<()> {
    ensure_sse_incomplete_within_cap(buffer.len().saturating_add(chunk.len()))?;
    buffer.push_str(chunk);
    Ok(())
}

/// Fail when `incomplete_len` — the bytes buffered for an SSE event that
/// has not yet seen its delimiter — exceeds
/// [`MAX_SSE_INCOMPLETE_BUFFER_BYTES`].
pub fn ensure_sse_incomplete_within_cap(incomplete_len: usize) -> Result<()> {
    if incomplete_len > MAX_SSE_INCOMPLETE_BUFFER_BYTES {
        anyhow::bail!(
            "SSE stream exceeded the maximum buffered incomplete-event size \
             ({incomplete_len} bytes > {MAX_SSE_INCOMPLETE_BUFFER_BYTES} byte limit); \
             aborting to bound memory use"
        );
    }
    Ok(())
}

/// Shared HTTP client for all generic provider requests. Creating a `reqwest::Client` is expensive
/// (~10ms due to TLS init, connection pool setup), so we reuse a single instance. Provider-specific
/// transports may override the User-Agent on individual requests when they intentionally need to
/// match an official client.
///
/// Deliberately NO overall `.timeout(..)` here (audit W-35): this same
/// client drives the long-lived SSE streaming requests of the Anthropic,
/// Copilot, ZCode, OpenAI, and OpenRouter runtimes, and reqwest's request
/// timeout covers the entire request including the streaming body — a
/// total timeout would abort healthy long generations mid-stream.
/// [`fresh_transport_client`] is not a separate non-streaming client
/// either (the same runtimes use it for streaming retries), so there is
/// no constructor where a blanket timeout would be safe to add. Stream
/// liveness is instead bounded per chunk by each runtime's idle timeout
/// (`stream_idle_timeout`), and non-streaming callers that need a total
/// deadline set `.timeout(..)` on their individual requests.
pub fn shared_http_client() -> reqwest::Client {
    use std::sync::OnceLock;
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(ALPHACODE_USER_AGENT)
                .connect_timeout(Duration::from_secs(20))
                .tcp_keepalive(Some(Duration::from_secs(30)))
                // Proactively detect half-dead pooled HTTP/2 connections before we
                // reuse them. Without keepalive pings, a stale multiplexed connection
                // (common behind NAT/VPN/proxy or flaky Wi-Fi) surfaces as
                // "http2 error: stream error received: unspecific protocol error".
                // Pinging while idle lets reqwest drop the connection instead.
                .http2_keep_alive_interval(Some(Duration::from_secs(25)))
                .http2_keep_alive_timeout(Duration::from_secs(20))
                .http2_keep_alive_while_idle(true)
                .pool_idle_timeout(Duration::from_secs(120))
                // Reduced from 8 to 2: free-tier providers (GMI Cloud, OpenRouter
                // free) have very tight rate limits, so maintaining 8 idle connections
                // per host is wasteful. 4 connections are enough for sequential
                // chat completions while allowing background catalog refresh
                // and health checks to run in parallel.
                .pool_max_idle_per_host(4)
                .build()
                .unwrap_or_else(|err| {
                    eprintln!("alphacode: failed to build shared provider HTTP client: {err}");
                    match reqwest::Client::builder()
                        .user_agent(ALPHACODE_USER_AGENT)
                        .build()
                    {
                        Ok(client) => client,
                        Err(fallback_err) => {
                            eprintln!(
                                "alphacode: failed to build fallback provider HTTP client: {fallback_err}"
                            );
                            reqwest::Client::new()
                        }
                    }
                })
        })
        .clone()
}

/// Fresh HTTP client for transport-fault retries.
///
/// Retrying on the shared pooled client can reuse *other* idle connections
/// established through the same broken network path (corrupting middlebox,
/// flaky NAT/VPN) that produced a TLS fault like `BadRecordMac` - so the
/// retry fails the same way. This client disables connection pooling, which
/// guarantees the retry opens a brand-new TCP+TLS connection (the property
/// that makes transport-fault retries actually succeed). Building a client
/// costs ~10ms, which is fine on a retry path that already backs off >=1s.
pub fn fresh_transport_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(ALPHACODE_USER_AGENT)
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .http2_keep_alive_interval(Some(Duration::from_secs(25)))
        .http2_keep_alive_timeout(Duration::from_secs(20))
        .http2_keep_alive_while_idle(true)
        // No pooled reuse: every request gets a fresh connection.
        .pool_max_idle_per_host(0)
        .build()
        .unwrap_or_else(|_| shared_http_client())
}

#[cfg(test)]
mod body_read_tests {
    use super::*;

    #[tokio::test]
    async fn capped_body_preserves_bytes_and_rejects_oversize() {
        let response = || reqwest::Response::from(http::Response::new("hello"));
        assert_eq!(
            read_body_capped(response(), 5).await.unwrap().as_slice(),
            b"hello"
        );
        assert!(read_body_capped(response(), 4).await.is_err());
    }

    #[tokio::test]
    async fn both_idle_and_total_deadlines_stop_a_stalled_body() {
        for (idle, total) in [
            (Duration::from_millis(1), Duration::from_secs(1)),
            (Duration::from_secs(1), Duration::from_millis(1)),
        ] {
            let stream = futures::stream::pending::<Result<bytes::Bytes, std::io::Error>>();
            let response =
                reqwest::Response::from(http::Response::new(reqwest::Body::wrap_stream(stream)));
            let error = read_body_capped_with_timeouts(response, 1024, idle, total)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("timed out"));
        }
    }
}
