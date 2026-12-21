use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::process::Command;
use tokio::time::sleep;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::time::timeout;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkWaitPlan {
    pub reason: String,
    pub listener_summary: String,
}

pub fn classify_network_interruption(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut parts = Vec::new();
    let mut current = Some(error);
    while let Some(err) = current {
        let text = err.to_string();
        parts.push(text);
        current = err.source();
    }
    classify_message(&parts.join(": "))
}

pub fn classify_message(message: &str) -> Option<String> {
    use crate::alphacode_provider_core::retry::{embedded_http_status, stream_retry_exhausted};

    // An HTTP response or an exhausted provider retry budget cannot be fixed
    // by replaying the prompt after a connectivity probe.
    if stream_retry_exhausted(message) || embedded_http_status(message).is_some() {
        return None;
    }
    classify_text(&message.to_ascii_lowercase())
}

fn classify_text(text: &str) -> Option<String> {
    let network_markers = [
        "connection reset",
        "connection aborted",
        "connection refused",
        "broken pipe",
        "network is unreachable",
        "network unreachable",
        "host is down",
        "no route to host",
        "not connected",
        // TLS-level drops. rustls reports an abrupt close as "peer closed
        // connection without sending TLS close_notify" (its docs URL spells
        // it "unexpected-eof", which the plain "unexpected eof" marker below
        // does not match).
        "close_notify",
        "peer closed connection",
        "tls handshake eof",
        // reqwest/hyper wrap connect-phase failures as "client error
        // (Connect)" and connection-level faults as "connection error: ...".
        "client error (connect)",
        "connection error",
        "dns error",
        "failed to lookup address",
        "temporary failure in name resolution",
        "name or service not known",
        "could not resolve host",
        "couldn't resolve host",
        "host is unreachable",
        "operation timed out",
        "timed out",
        "error trying to connect",
        "connection closed before message completed",
        "unexpected eof",
        "end of file before message completed",
    ];
    if network_markers.iter().any(|marker| text.contains(marker)) {
        return Some("the network connection appears to have dropped".to_string());
    }
    None
}

pub fn wait_plan() -> NetworkWaitPlan {
    #[cfg(target_os = "linux")]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for Linux netlink changes via `ip monitor`; also verifying with reconnect probes"
                    .to_string(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        return NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for macOS route/interface changes via `route -n monitor`; also verifying with reconnect probes"
                    .to_string(),
        };
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary: "waiting with lightweight reconnect probes".to_string(),
        }
    }
}

pub async fn wait_until_probably_online() {
    let mut delay = Duration::from_secs(1);
    loop {
        if probe_connectivity().await {
            return;
        }
        wait_for_platform_change_or_delay(delay).await;
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

pub async fn is_probably_online() -> bool {
    probe_connectivity().await
}

async fn probe_connectivity() -> bool {
    let client = crate::alphacode_provider_core::shared_http_client();
    let request = client
        .head("https://www.gstatic.com/generate_204")
        .timeout(Duration::from_secs(5));
    matches!(request.send().await, Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 204)
}

async fn wait_for_platform_change_or_delay(delay: Duration) {
    #[cfg(target_os = "linux")]
    {
        if command_exists("ip") {
            let fut = wait_for_command_output("ip", &["monitor", "link", "address", "route"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if command_exists("route") {
            let fut = wait_for_command_output("route", &["-n", "monitor"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    sleep(delay).await;
}

/// Whether `command` resolves to an executable on `PATH`, resolved by
/// walking `PATH` directly. This used to shell out to
/// `sh -c "command -v <name>"` with the name interpolated unquoted (the
/// single-quote escaping applied to it was ineffective without surrounding
/// quotes), so any future caller passing untrusted input would have been
/// an OS command injection. The walk mirrors the doctor's PATH resolution:
/// empty and relative `PATH` entries are skipped, so a binary dropped in
/// the current directory is never picked up.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn command_exists(command: &str) -> bool {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    command_exists_in(command, std::env::split_paths(&path_var))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn command_exists_in(command: &str, dirs: impl IntoIterator<Item = std::path::PathBuf>) -> bool {
    if command.is_empty() {
        return false;
    }
    // A name containing a separator is a path, not a PATH lookup (the same
    // rule `command -v` applies).
    if command.contains('/') {
        return is_executable_file(std::path::Path::new(command));
    }
    dirs.into_iter()
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        .any(|dir| is_executable_file(&dir.join(command)))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn wait_for_command_output(command: &str, args: &[&str]) {
    let mut command_builder = Command::new(command);
    command_builder
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match command_builder.spawn() {
        Ok(child) => child,
        Err(_) => return,
    };
    if let Some(mut stdout) = child.stdout.take() {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 1];
        let _ = stdout.read(&mut buf).await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_rate_limit_with_timeout_metadata_is_not_offline() {
        let message = "OpenAI-compatible chat request failed\n  timeout: 180s\n  status: 429 Too Many Requests\n  response: {\"error\":{\"code\":\"server_busy\"}}";
        assert!(classify_message(message).is_none());
    }

    #[test]
    fn classifies_common_network_errors() {
        assert!(classify_message("connection reset by peer").is_some());
        assert!(classify_message("temporary failure in name resolution").is_some());
        assert!(classify_message("network is unreachable").is_some());
        assert!(classify_message("401 unauthorized").is_none());
    }

    /// Real error strings harvested from ~/.alphacode/logs. Every wifi-outage
    /// shape observed in the wild must classify as a network interruption so
    /// the wait-for-network path engages instead of failing the turn.
    #[test]
    fn classifies_real_world_outage_errors() {
        let real_errors = [
            // DNS failure: wifi down when a new request starts, or link up
            // before DHCP delivers DNS servers.
            "Failed to send request to Anthropic API: error sending request for url \
             (https://api.anthropic.com/v1/messages): client error (Connect): dns error: \
             failed to lookup address information: Name or service not known",
            "error sending request for url (https://models.dev/api.json): client error \
             (Connect): dns error: failed to lookup address information: Temporary failure \
             in name resolution",
            // Stale pooled HTTP/2 connection dying after an outage.
            "Failed to send request to Anthropic API: error sending request for url \
             (https://api.anthropic.com/v1/messages): client error (SendRequest): \
             http2 error: keep-alive timed out: operation timed out",
            // rustls abrupt-close shape (docs URL spells "unexpected-eof" so
            // the plain "unexpected eof" marker never matched it).
            "error sending request for url (https://generativelanguage.googleapis.com/v1beta/models): \
             client error (SendRequest): connection error: peer closed connection without \
             sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof",
            // Connect-phase timeout.
            "error sending request for url (https://html.duckduckgo.com/html/): \
             client error (Connect): operation timed out",
            // Connection-level timeout on an established connection.
            "error sending request for url (https://dblp.org/search/author/api): \
             client error (SendRequest): connection error: timed out",
            // TLS handshake dying mid-outage.
            "error sending request for url (https://generativelanguage.googleapis.com/v1beta/models): \
             client error (Connect): tls handshake eof",
            // Body cut off mid-stream.
            "error decoding response body: request or response body error: operation timed out",
        ];
        for error in real_errors {
            assert!(
                classify_message(error).is_some(),
                "should classify as network interruption: {error}"
            );
        }
    }

    /// Deterministic failures must NOT trigger the wait-for-network path,
    /// otherwise a bad API key or exhausted quota would hang forever waiting
    /// for connectivity that is already fine.
    #[test]
    fn does_not_classify_deterministic_failures() {
        let deterministic = [
            "401 unauthorized",
            "403 forbidden: permission_denied",
            "invalid x-api-key",
            "404 not_found_error: model: claude-fable-5",
            "insufficient_quota: your credit balance is too low",
            "400 bad request: context length exceeded",
            "content_policy_violation",
        ];
        for error in deterministic {
            assert!(
                classify_message(error).is_none(),
                "should NOT classify as network interruption: {error}"
            );
        }
    }

    /// The AgentRouter misfire that started this guard: the gateway answered
    /// with HTTP 400 ("please use /v1/responses instead"), and its annotated
    /// diagnostic embedded BOTH a `timeout: 600s` line and `status: 400`. The
    /// bare substring classifier matched `timeout` and claimed the network had
    /// dropped, sending recovery into a reconnect-probe loop instead of
    /// failing the turn on the real (permanent) cause.
    #[test]
    fn annotated_4xx_with_timeout_budget_is_not_network_evidence() {
        let annotated = "HTTP 400 (bad request): the provider rejected the request payload.\n\n\
            OpenAI-compatible chat request failed\n\
            \x20 endpoint: https://example-gateway.invalid/v1/chat/completions\n\
            \x20 model: gpt-5.6-sol\n\
            \x20 status: 400 Bad Request\n\
            \x20 response: {\"error\":{\"message\":\"model does not support \
            chat completions, use /v1/responses instead\",\"timeout\": 600}}";
        assert!(
            classify_message(annotated).is_none(),
            "a gateway that returned HTTP 400 is not an offline network"
        );
    }

    #[test]
    fn gateway_timeout_and_exhausted_retries_do_not_start_network_reconnect() {
        assert!(
            classify_message(
                "openai-compatible chat request failed\n  status: 504 gateway timeout\n  \
             timeout: 180s"
            )
            .is_none()
        );
        assert!(classify_message("HTTP 503 Service Unavailable: upstream timed out").is_none());
        assert!(
            classify_message(
                "Provider request retry limit reached after 3 attempts: connection reset"
            )
            .is_none()
        );
        assert!(classify_message("connection reset by peer").is_some());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn write_tool(dir: &std::path::Path, name: &str, mode: u32) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let tool = dir.join(name);
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(mode)).unwrap();
        tool
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn command_exists_in_finds_executable_on_path() {
        let dir = tempfile::tempdir().unwrap();
        write_tool(dir.path(), "ip", 0o755);
        assert!(command_exists_in("ip", [dir.path().to_path_buf()]));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn command_exists_in_rejects_missing_and_non_executable() {
        let dir = tempfile::tempdir().unwrap();
        write_tool(dir.path(), "ip", 0o644);
        assert!(!command_exists_in("ip", [dir.path().to_path_buf()]));
        assert!(!command_exists_in("route", [dir.path().to_path_buf()]));
        assert!(!command_exists_in("", [dir.path().to_path_buf()]));
        // A non-executable earlier entry does not shadow an executable
        // later one, matching `command -v`.
        let later = tempfile::tempdir().unwrap();
        write_tool(later.path(), "ip", 0o755);
        assert!(command_exists_in(
            "ip",
            [dir.path().to_path_buf(), later.path().to_path_buf()]
        ));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn command_exists_in_skips_relative_dirs_and_checks_paths_directly() {
        let dir = tempfile::tempdir().unwrap();
        let tool = write_tool(dir.path(), "ip", 0o755);
        // Relative PATH entries resolve against the cwd and are never
        // consulted.
        assert!(!command_exists_in(
            "ip",
            [std::path::PathBuf::from("relative/bin")]
        ));
        assert!(!command_exists_in("ip", [std::path::PathBuf::new()]));
        // A name with a separator is checked as a path, not searched.
        assert!(command_exists_in(&tool.to_string_lossy(), []));
        assert!(!command_exists_in("/nonexistent/ip", []));
        // Shell metacharacters in the name are just a (missing) file name:
        // nothing is ever handed to a shell.
        assert!(!command_exists_in(
            "ip; echo pwned",
            [dir.path().to_path_buf()]
        ));
    }
}
