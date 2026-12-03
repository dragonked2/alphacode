use super::{HttpFlowTool, Tool, ToolContext};
use serde_json::json;
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn forwarded_header_variation_changes_only_a_trusting_lab_identity() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut counts = HashMap::new();
        let mut peers = Vec::new();
        for _ in 0..4 {
            let (mut socket, peer) = listener.accept().await.unwrap();
            peers.push(peer.ip());
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut bytes = [0; 1024];
                let n = socket.read(&mut bytes).await.unwrap();
                assert!(n > 0);
                request.extend_from_slice(&bytes[..n]);
                assert!(request.len() < 4096);
            }
            let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
            let path = request.split_whitespace().nth(1).unwrap();
            let forwarded = request
                .lines()
                .find_map(|line| line.strip_prefix("x-forwarded-for:"))
                .unwrap()
                .trim();
            // Intentionally vulnerable fixture: only this route trusts an
            // unvalidated client-supplied forwarding header.
            let identity = if path == "/trusting" {
                forwarded.to_string()
            } else {
                peer.ip().to_string()
            };
            let count = counts.entry((path.to_string(), identity)).or_insert(0);
            *count += 1;
            let status = if *count == 1 {
                "200 OK"
            } else {
                "429 Too Many Requests"
            };
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        assert!(peers.iter().all(|ip| *ip == peers[0]));
        assert!(peers[0].is_loopback());
    });
    let session = "forwarded-header-local-lab";
    let policy = crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
        std::slice::from_ref(&base),
        &[],
        true,
        &[],
        1,
        1,
    );
    super::super::scope::set_session_scope(session, Some(policy));
    let tool = HttpFlowTool::new();
    for (path, header, status) in [
        ("safe", "198.51.100.1", 200),
        ("safe", "198.51.100.2", 429),
        ("trusting", "198.51.100.1", 200),
        ("trusting", "198.51.100.2", 200),
    ] {
        let context = ToolContext {
            session_id: session.into(),
            message_id: "m".into(),
            tool_call_id: "lab".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let output = tool
            .execute(
                json!({"url": format!("{base}/{path}"), "headers": {"X-Forwarded-For": header}}),
                context,
            )
            .await
            .unwrap();
        assert!(
            output.output.starts_with(&format!("HTTP {status}")),
            "{}",
            output.output
        );
    }
    super::super::scope::set_session_scope(session, None);
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}
