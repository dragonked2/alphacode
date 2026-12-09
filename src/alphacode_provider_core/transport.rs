//! Shared transport-level error classification for provider runtimes.
//!
//! Every provider (Anthropic, OpenAI, Gemini, Cursor, ...) needs to decide
//! whether a request failure is a transient transport fault worth retrying on
//! a fresh connection, or a real error to surface. Keeping the classifier here
//! ensures all providers recognize the same fault vocabulary.

use std::borrow::Cow;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
use memchr::memmem;

/// Send a streaming provider request with an independent response-header budget.
pub async fn send_stream_request(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    send_with_initial_response_timeout(request, stream_response_header_timeout()).await
}

pub(crate) fn stream_response_header_timeout() -> Duration {
    Duration::from_secs(
        crate::config::config()
            .provider
            .stream_response_header_timeout_secs
            .max(1),
    )
}

/// Fallback for streams that stop emitting events without reporting a transport error.
pub(crate) fn stream_event_watchdog_timeout() -> Duration {
    crate::alphacode_base::provider::max_stream_idle_timeout()
        .max(stream_response_header_timeout())
        .saturating_add(Duration::from_secs(30))
}

/// Send a request while bounding the wait for response headers.
///
/// Reqwest's `send` future covers connection establishment and the wait for
/// response headers, but streaming body reads happen after it resolves. Provider
/// stream loops apply their own idle timeout to those body reads, so using a
/// separate budget here closes the zero-response-bytes gap without imposing an
/// overall deadline on a legitimately long stream.
pub async fn send_with_initial_response_timeout(
    request: reqwest::RequestBuilder,
    timeout: Duration,
) -> Result<reqwest::Response> {
    let (client, request) = request.build_split();
    let request = request?;
    let origin = request.url().origin();
    // Admission is the in-process gate only (concurrency + bounded pacing).
    // There is deliberately no cross-process budget/cooldown check here: a
    // provider 429 surfaces as the response below instead of being parked in
    // a shared ledger that outlives the request (and any API-key change).
    let _permit = super::gate::acquire_for_origin(&origin).await?;

    super::request_audit::record(request.url(), request.method());
    let response = tokio::time::timeout(timeout, client.execute(request))
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Initial response timeout: no response headers received within {timeout:?}"
            )
        })??;
    if matches!(response.status().as_u16(), 429 | 503) {
        let hint = super::retry_after::retry_after(response.headers()).map(|hint| hint.remaining());
        super::gate::note_rate_limited_for_origin(&origin, hint).await;
    } else if response.status().is_success() {
        super::gate::note_success_for_origin(&origin);
    }

    Ok(response)
}

/// Surface the strongest retry hint carried by a gateway error — header or
/// body — to the caller, even when the Retry-After header is missing or
/// shorter. Callers may redact the body after this step.
///
/// The hint is only *returned*: it feeds the caller's own per-request retry
/// decision. It is never persisted as a cross-process cooldown, so it cannot
/// park later requests (or survive an API-key/provider switch) the way the
/// removed shared-ledger deferral did.
pub(crate) async fn observe_error_body_retry_after(
    _url: &url::Url,
    status: reqwest::StatusCode,
    header: Option<super::retry_after::RetryAfter>,
    body: &str,
) -> Option<super::retry_after::RetryAfter> {
    if !matches!(status.as_u16(), 429 | 503) {
        return header;
    }
    let Some(seconds) = super::retry_after::retry_after_seconds_from_text(body) else {
        return header;
    };
    let delay = Duration::from_secs(seconds);
    if header.is_some_and(|hint| hint.remaining() >= delay) {
        return header;
    }
    Some(super::retry_after::RetryAfter::new(delay))
}

/// Whether an error message describes a transient transport-level fault
/// (connection reset, DNS hiccup, TLS teardown, HTTP/2 stream error, ...)
/// that is likely to succeed on retry with a fresh connection.
///
/// Implementation notes:
///   - Patterns are stored in lowercase and matched with `memmem::Finder`,
///     which is SIMD-accelerated (typically 10-50x faster than `str::contains`
///     for short needles on long haystacks).
///   - The ASCII-lowercased view of the input is built into a 512-byte stack
///     buffer; only inputs longer than that fall back to a heap allocation
///     (rare for error messages).
pub fn is_transient_transport_error(error_str: &str) -> bool {
    let mut stack_buf = [0u8; 512];
    let lowered: Cow<[u8]> = ascii_lower_into(error_str, &mut stack_buf);
    for finder in TRANSIENT_FINDERS.get_or_init(build_finders) {
        if finder.find(lowered.as_ref()).is_some() {
            return true;
        }
    }
    false
}

/// Lowercases ASCII bytes of `input` into `buf` and returns the populated
/// prefix. If the input is longer than the buffer, allocates once on the
/// heap for the same purpose. The returned slice never aliases `input`.
fn ascii_lower_into<'a>(input: &str, buf: &'a mut [u8]) -> Cow<'a, [u8]> {
    let bytes = input.as_bytes();
    if bytes.len() > buf.len() {
        let mut owned = Vec::with_capacity(bytes.len());
        for &b in bytes {
            owned.push(b.to_ascii_lowercase());
        }
        Cow::Owned(owned)
    } else {
        for (dst, &src) in buf.iter_mut().zip(bytes.iter()) {
            *dst = src.to_ascii_lowercase();
        }
        Cow::Borrowed(&buf[..bytes.len()])
    }
}

fn build_finders() -> Vec<memchr::memmem::Finder<'static>> {
    TRANSIENT_PATTERNS
        .iter()
        .map(|p| memchr::memmem::Finder::new(p.as_bytes()))
        .collect()
}

/// All transient transport patterns, lowercase, longest-first.
static TRANSIENT_PATTERNS: &[&str] = &[
    // TLS / crypto failures
    "decryption failed or bad record mac",
    "fatal alert: badrecordmac",
    "fatal alert: bad_record_mac",
    "received fatal alert: badrecordmac",
    "received fatal alert: bad_record_mac",
    "tls handshake eof",
    "tls alert",
    "ssl error",
    "ssl_error",
    "certificate verify failed",
    "cert has expired",
    // DNS / network
    "temporary failure in name resolution",
    "failed to lookup address information",
    "name or service not known",
    "no route to host",
    "network is unreachable",
    "host is unreachable",
    "dns error",
    "dns probe",
    // Connection lifecycle
    "client error (connect)",
    "connection reset",
    "connection closed",
    "connection refused",
    "connection aborted",
    "connection error",
    "connection abort",
    "connection pool closed",
    "broken connection",
    "broken pipe",
    "peer closed connection",
    "eof before message",
    "channel closed",
    "channel receive error",
    "socket closed",
    // HTTP/2
    "http2 error",
    "go away",
    "goaway",
    "stream error",
    "refused_stream",
    "refused stream",
    "unspecific protocol error",
    "protocol error",
    "enhance_your_calm",
    // Body / stream errors
    "request or response body error",
    "incomplete message",
    "unexpected eof",
    "connection interrupted",
    "close_notify",
    "error decoding",
    "error reading",
    // Timeout
    "operation timed out",
    "timed out",
    "timeout",
    "io error",
    // Server overload signals
    "server is overloaded",
    "server overload",
    "server too busy",
    "capacity exceeded",
    "try again later",
    "service temporarily unavailable",
];

static TRANSIENT_FINDERS: OnceLock<Vec<memmem::Finder<'static>>> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::{is_transient_transport_error, send_with_initial_response_timeout};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[tokio::test]
    #[ignore = "exercises a real 181-second wait on a loopback HTTP connection"]
    async fn provider_can_wait_more_than_180_seconds_for_headers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            tokio::time::sleep(Duration::from_secs(181)).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let started = Instant::now();
        let response = super::send_stream_request(client.post(url)).await.unwrap();
        assert_eq!(response.text().await.unwrap(), "ok");
        assert!(started.elapsed() > Duration::from_secs(180));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn body_only_cooldown_hint_is_returned_without_blocking_the_origin() {
        // Regression for the removed shared-cooldown deferral: a long
        // body-carried hint (the 3,208s shape) is returned to the caller for
        // its own retry decision, but it must not park later requests to the
        // same origin — the next request goes out immediately.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = url::Url::parse(&format!("http://{address}/chat/completions")).unwrap();
        let hint = super::observe_error_body_retry_after(
            &url,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            None,
            r#"{"error":{"metadata":{"retry_after_seconds":3208}}}"#,
        )
        .await
        .unwrap();
        assert!(hint.remaining() > Duration::from_secs(3207));

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            assert!(stream.read(&mut [0_u8; 4096]).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            super::send_stream_request(
                reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .post(url.join("/responses").unwrap()),
            ),
        )
        .await
        .expect("no local deferral may park the next request")
        .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn hour_long_retry_after_surfaces_as_a_response_not_a_local_deferral() {
        // The provider's 429 (even with a 3,541s Retry-After) is returned to
        // the caller as the response; the transport itself neither hides it
        // behind a local "deferred" error nor waits it out.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            assert!(stream.read(&mut [0_u8; 4096]).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3541\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let started = Instant::now();
        let first = send_with_initial_response_timeout(
            client.post(format!("http://{address}/chat/completions")),
            Duration::from_secs(3),
        )
        .await
        .unwrap();
        assert_eq!(first.status().as_u16(), 429);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the 429 must surface immediately, not after a local wait"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn retry_after_delays_the_next_request_to_the_same_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for response in [
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                assert!(stream.read(&mut [0_u8; 4096]).unwrap() > 0);
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let timeout = Duration::from_secs(3);
        let first = send_with_initial_response_timeout(
            client.post(format!("http://{address}/chat/completions")),
            timeout,
        )
        .await
        .unwrap();
        assert_eq!(first.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

        let started = Instant::now();
        let second = send_with_initial_response_timeout(
            client.post(format!("http://{address}/responses")),
            timeout,
        )
        .await
        .unwrap();
        assert_eq!(second.status(), reqwest::StatusCode::OK);
        assert!(started.elapsed() >= Duration::from_millis(900));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn accepted_request_without_response_headers_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind blackhole server");
        let address = listener.local_addr().expect("read blackhole address");
        let (request_seen_tx, request_seen_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set request read timeout");
            let mut request = [0_u8; 4096];
            let bytes_read = stream.read(&mut request).expect("read request");
            assert!(bytes_read > 0, "client should send request bytes");
            request_seen_tx.send(()).expect("report request received");

            // Keep the socket open without sending status or response headers.
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });

        let request = reqwest::Client::new()
            .post(format!("http://{address}/chat/completions"))
            .body("{}");
        let timeout = Duration::from_millis(250);
        let started = Instant::now();
        let error = send_with_initial_response_timeout(request, timeout)
            .await
            .expect_err("blackholed response should time out");

        assert!(
            error.to_string().contains("Initial response timeout"),
            "unexpected error: {error:#}"
        );
        assert!(
            is_transient_transport_error(&error.to_string()),
            "initial response timeouts must enter provider retry machinery"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "initial response wait exceeded its timeout"
        );
        request_seen_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("server should receive the request before the timeout");

        let _ = release_tx.send(());
        server.join().expect("blackhole server should exit");
    }

    #[test]
    fn http2_stream_protocol_error_is_transient() {
        // Exact shape reqwest/h2 surfaces for a reset on a reused HTTP/2 connection.
        let msg = "error sending request for url (https://api.anthropic.com/v1/messages): \
                   client error (SendRequest): http2 error: stream error received: \
                   unspecific protocol error detected";
        assert!(is_transient_transport_error(msg));
    }

    #[test]
    fn http2_goaway_and_refused_stream_are_transient() {
        assert!(is_transient_transport_error("http2 error: GOAWAY received"));
        assert!(is_transient_transport_error("stream error: REFUSED_STREAM"));
    }

    #[test]
    fn auth_errors_are_not_transient() {
        assert!(!is_transient_transport_error("401 unauthorized"));
        assert!(!is_transient_transport_error("invalid x-api-key"));
    }

    /// Real transport-error shapes harvested from ~/.alphacode/logs.
    #[test]
    fn real_world_transport_errors_are_transient() {
        let real_errors = [
            "client error (Connect): dns error: failed to lookup address information: \
             Name or service not known",
            "client error (SendRequest): http2 error: keep-alive timed out: operation timed out",
            "client error (SendRequest): connection error: peer closed connection without \
             sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof",
            "client error (Connect): operation timed out",
            "client error (SendRequest): connection error: timed out",
            "client error (Connect): tls handshake eof",
            "error decoding response body: request or response body error: operation timed out",
        ];
        for error in real_errors {
            assert!(
                is_transient_transport_error(error),
                "should be transient: {error}"
            );
        }
    }
}
