use super::*;
use std::time::Duration;

fn empty_history_event(id: u64, session_id: &str) -> ServerEvent {
    ServerEvent::History {
        id,
        session_id: session_id.to_string(),
        messages: Vec::new(),
        images: Vec::new(),
        provider_name: None,
        provider_model: None,
        available_models: Vec::new(),
        available_model_routes: Vec::new(),
        mcp_servers: Vec::new(),
        skills: Vec::new(),
        total_tokens: None,
        token_usage_totals: None,
        all_sessions: Vec::new(),
        client_count: Some(1),
        is_canary: Some(false),
        server_version: None,
        server_name: None,
        server_icon: None,
        server_has_update: Some(false),
        was_interrupted: Some(false),
        reload_recovery: None,
        connection_type: None,
        status_detail: None,
        upstream_provider: None,
        resolved_credential: None,
        reasoning_effort: None,
        service_tier: None,
        subagent_model: None,
        autoreview_enabled: None,
        autojudge_enabled: None,
        compaction_mode: Default::default(),
        activity: None,
        side_panel: Default::default(),
    }
}

#[tokio::test]
async fn protocol_bootstrap_waits_for_identity_history_and_replays_events() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();
    let payload = [
        ServerEvent::SessionId {
            session_id: "session-1".to_string(),
        },
        empty_history_event(8, "session-1"),
        ServerEvent::Done { id: 7 },
    ]
    .iter()
    .map(crate::protocol::encode_event)
    .collect::<String>();
    writer
        .write_all(payload.as_bytes())
        .await
        .expect("bootstrap events should write");
    writer.flush().await.expect("bootstrap events should flush");

    remote
        .await_protocol_bootstrap(7, Some(8), Some("session-1"))
        .await
        .expect("protocol bootstrap should attach");
    assert_eq!(remote.session_id(), Some("session-1"));
    assert!(remote.has_loaded_history());
    assert_eq!(remote.pending_events.len(), 3);

    assert!(matches!(
        remote.next_event().await,
        RemoteRead::Event(ServerEvent::SessionId { .. })
    ));
    assert!(matches!(
        remote.next_event().await,
        RemoteRead::Event(ServerEvent::History { .. })
    ));
    assert!(matches!(
        remote.next_event().await,
        RemoteRead::Event(ServerEvent::Done { id: 7 })
    ));
}

#[tokio::test]
async fn protocol_bootstrap_rejects_request_error_instead_of_reporting_connected() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();
    writer
        .write_all(
            crate::protocol::encode_event(&ServerEvent::Error {
                id: 7,
                message: "requested session does not exist".to_string(),
                retry_after_secs: None,
            })
            .as_bytes(),
        )
        .await
        .expect("bootstrap error should write");

    let error = remote
        .await_protocol_bootstrap(7, None, Some("missing-session"))
        .await
        .expect_err("request error must fail bootstrap");
    assert!(error.to_string().contains("does not exist"));
}

#[tokio::test]
async fn protocol_bootstrap_waits_for_delayed_history() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();
    tokio::spawn(async move {
        let payload = [
            ServerEvent::SessionId {
                session_id: "session-delayed".to_string(),
            },
            ServerEvent::Done { id: 7 },
        ]
        .iter()
        .map(crate::protocol::encode_event)
        .collect::<String>();
        writer
            .write_all(payload.as_bytes())
            .await
            .expect("bootstrap events should write");
        writer.flush().await.expect("bootstrap events should flush");
        tokio::time::sleep(Duration::from_millis(50)).await;
        writer
            .write_all(
                crate::protocol::encode_event(&empty_history_event(8, "session-delayed"))
                    .as_bytes(),
            )
            .await
            .expect("delayed history should write");
        writer.flush().await.expect("delayed history should flush");
    });

    remote
        .await_protocol_bootstrap_with_timeout(
            7,
            Some(8),
            Some("session-delayed"),
            Duration::from_secs(1),
        )
        .await
        .expect("delayed history should still satisfy bootstrap");
    assert!(remote.has_loaded_history());
    assert_eq!(remote.pending_events.len(), 3);
}

#[tokio::test]
async fn protocol_bootstrap_has_a_bounded_timeout_when_history_never_arrives() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();
    let payload = [
        ServerEvent::SessionId {
            session_id: "session-timeout".to_string(),
        },
        ServerEvent::Done { id: 7 },
    ]
    .iter()
    .map(crate::protocol::encode_event)
    .collect::<String>();
    writer
        .write_all(payload.as_bytes())
        .await
        .expect("bootstrap events should write");
    writer.flush().await.expect("bootstrap events should flush");

    let error = remote
        .await_protocol_bootstrap_with_timeout(
            7,
            Some(8),
            Some("session-timeout"),
            Duration::from_millis(40),
        )
        .await
        .expect_err("missing history must not leave bootstrap pending forever");
    assert!(error.to_string().contains("history=false"));
}

#[tokio::test]
async fn detached_auth_changed_notification_does_not_wait_for_writer_lock() {
    let mut remote = RemoteConnection::dummy();
    let writer = remote.writer();
    let _guard = writer.lock().await;

    let start = Instant::now();
    remote.notify_auth_changed_detached();
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(50),
        "detached notify_auth_changed should return immediately, took {:?}",
        elapsed
    );
    assert_eq!(remote.next_request_id, 2);
}

#[tokio::test]
async fn detached_auth_changed_notification_sends_provider_hint() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (reader, _writer) = peer.into_split();
    let mut reader = BufReader::new(reader);

    remote.notify_auth_changed_for_provider_detached(Some("azure-openai"));

    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(1), reader.read_line(&mut line))
        .await
        .expect("auth changed request should be sent before timeout")
        .expect("auth changed request should be readable by peer");

    assert_eq!(remote.next_request_id, 2);
    assert!(matches!(
        serde_json::from_str::<Request>(&line).expect("auth changed request should deserialize"),
        Request::NotifyAuthChanged {
            id: 1,
            provider: Some(provider),
            auth: None,
            prefer_strongest: false,
        } if provider == "azure-openai"
    ));
}

#[tokio::test]
async fn next_event_skips_stray_non_json_lines_before_valid_event() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    writer
        .write_all(b"raw tool output leaked onto protocol\n")
        .await
        .expect("stray line should write");
    writer
        .write_all(crate::protocol::encode_event(&ServerEvent::Done { id: 7 }).as_bytes())
        .await
        .expect("valid event should write");

    match remote.next_event().await {
        RemoteRead::Event(ServerEvent::Done { id }) => assert_eq!(id, 7),
        other => panic!("expected Done event after stray line, got {other:?}"),
    }
}

/// Regression for issue #422: a single corrupt frame (e.g. the tail half of
/// a split multi-megabyte event, or an event variant this client build does
/// not know) must not permanently kill the session. The client should skip
/// the bad line, resync on the next newline, and deliver the next valid
/// event.
#[tokio::test]
async fn next_event_skips_corrupt_json_frame_and_recovers() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    // Corrupt JSON that passes the '{' prefix check but fails to parse.
    writer
        .write_all(b"{\"type\":\"done\",\"id\":\n")
        .await
        .expect("corrupt frame should write");
    // Valid JSON that is not a ServerEvent (unknown variant / wrong shape).
    writer
        .write_all(b"{\"type\":\"event_from_a_newer_server_version\"}\n")
        .await
        .expect("unknown-variant frame should write");
    writer
        .write_all(crate::protocol::encode_event(&ServerEvent::Done { id: 9 }).as_bytes())
        .await
        .expect("valid event should write");

    match remote.next_event().await {
        RemoteRead::Event(ServerEvent::Done { id }) => assert_eq!(id, 9),
        other => panic!("expected Done event after corrupt frames, got {other:?}"),
    }
}

/// A stream that keeps failing to parse (real protocol/version mismatch)
/// must still disconnect once the stray-line budget is exhausted, instead
/// of spinning forever.
#[tokio::test]
async fn next_event_disconnects_after_too_many_corrupt_json_frames() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    for _ in 0..MAX_STRAY_REMOTE_PROTOCOL_LINES {
        writer
            .write_all(b"{\"not\":\"a server event\"}\n")
            .await
            .expect("corrupt frame should write");
    }

    match remote.next_event().await {
        RemoteRead::Disconnected(RemoteDisconnectReason::Protocol(message)) => {
            assert!(
                message.contains("too many unparseable protocol lines"),
                "unexpected protocol disconnect message: {message}"
            );
        }
        other => panic!("expected protocol disconnect after budget exhaustion, got {other:?}"),
    }
}

#[tokio::test]
async fn clear_sends_clear_request_to_remote_server() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (reader, _writer) = peer.into_split();
    let mut reader = BufReader::new(reader);

    let request_id = remote.clear().await.expect("clear request should send");

    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .expect("clear request should be readable by peer");
    assert_eq!(request_id, 1);
    assert_eq!(remote.next_request_id, 2);
    assert!(matches!(
        serde_json::from_str::<Request>(&line).expect("clear request should deserialize"),
        Request::Clear { id: 1 }
    ));
}

/// Regression test for the "stuck on loading session…" bug.
///
/// `next_event` runs as a branch in the client `tokio::select!`. If it were
/// not cancellation safe, a large `History` payload that is mid-read when a
/// peer branch (redraw tick, terminal event) wins the race would lose the
/// bytes already consumed from the socket and desync the protocol stream.
/// Here we cancel `next_event` repeatedly while a large event is still
/// streaming in, then confirm the event is delivered intact.
#[tokio::test]
async fn next_event_is_cancellation_safe_for_large_payloads() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    // A History-sized payload: a single string field large enough to span
    // many socket reads, mimicking the multi-megabyte base64 image data
    // carried by a real `History` event for an image-bearing session.
    let big_text = "x".repeat(2 * 1024 * 1024);
    let event = ServerEvent::StatusDetail {
        detail: big_text.clone(),
    };
    let encoded = crate::protocol::encode_event(&event);
    let encoded_len = encoded.len();

    // Feed the encoded event in small chunks from a background task, so the
    // reader sees a partially-available line for most of the test.
    let writer_task = tokio::spawn(async move {
        for chunk in encoded.as_bytes().chunks(4096) {
            writer
                .write_all(chunk)
                .await
                .expect("chunk should write to peer");
            // Yield so the reader gets a chance to observe a partial line.
            tokio::task::yield_now().await;
        }
    });

    // Repeatedly start and immediately cancel `next_event` (the `select!`
    // peer "wins" via a zero-delay timeout) until the full line arrives.
    let event = loop {
        tokio::select! {
            biased;
            read = remote.next_event() => break read,
            _ = tokio::time::sleep(Duration::from_micros(50)) => {
                // Cancellation point: the in-flight `next_event` future is
                // dropped here. A cancellation-unsafe reader would lose
                // buffered bytes and never reassemble the event.
            }
        }
    };

    writer_task.await.expect("writer task should finish");

    match event {
        RemoteRead::Event(ServerEvent::StatusDetail { detail }) => {
            assert_eq!(
                detail.len(),
                big_text.len(),
                "large payload must survive repeated cancellations intact"
            );
            assert!(detail.bytes().all(|b| b == b'x'));
        }
        other => panic!("expected intact event after cancellations, got {other:?}"),
    }
    assert_eq!(
        remote.protocol_bytes_scanned, encoded_len,
        "fragmented frame assembly must inspect each protocol byte exactly once"
    );
}

/// A single logical event split across multiple socket writes (no trailing
/// newline until the end) must be reassembled into one event.
#[tokio::test]
async fn next_event_reassembles_event_split_across_reads() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    let encoded = crate::protocol::encode_event(&ServerEvent::Done { id: 9 });
    let bytes = encoded.as_bytes();
    let mid = bytes.len() / 2;
    writer
        .write_all(&bytes[..mid])
        .await
        .expect("first half should write");
    // Give the reader a chance to observe the partial line.
    tokio::task::yield_now().await;
    writer
        .write_all(&bytes[mid..])
        .await
        .expect("second half should write");

    match remote.next_event().await {
        RemoteRead::Event(ServerEvent::Done { id }) => assert_eq!(id, 9),
        other => panic!("expected reassembled Done event, got {other:?}"),
    }
}

/// Two events delivered back-to-back in a single socket write must both be
/// returned, with the second served from the buffer without another read.
#[tokio::test]
async fn next_event_serves_multiple_buffered_events() {
    let mut remote = RemoteConnection::dummy();
    let peer = remote
        ._dummy_peer
        .take()
        .expect("dummy remote should retain peer stream");
    let (_reader, mut writer) = peer.into_split();

    let mut payload = crate::protocol::encode_event(&ServerEvent::Done { id: 1 });
    payload.push_str(&crate::protocol::encode_event(&ServerEvent::Done { id: 2 }));
    writer
        .write_all(payload.as_bytes())
        .await
        .expect("both events should write in one chunk");
    drop(writer);

    match remote.next_event().await {
        RemoteRead::Event(ServerEvent::Done { id }) => assert_eq!(id, 1),
        other => panic!("expected first Done event, got {other:?}"),
    }
    match remote.next_event().await {
        RemoteRead::Event(ServerEvent::Done { id }) => assert_eq!(id, 2),
        other => panic!("expected second Done event, got {other:?}"),
    }
}

/// A single multi-megabyte protocol line (e.g. a `History` event with
/// embedded images) must not pin its full capacity inside the persistent
/// `read_buffer` for the rest of the connection. Once the line drains, the
/// buffer shrinks back to a bounded size, preserving any partial remainder.
#[tokio::test]
async fn take_buffered_line_shrinks_oversized_read_buffer() {
    let mut remote = RemoteConnection::dummy();
    let large_len = 4 * 1024 * 1024;
    remote.read_buffer.resize(large_len, b'x');
    remote.read_buffer.push(b'\n');
    // Trailing partial fragment of the next line must survive the shrink.
    remote.read_buffer.extend_from_slice(b"{\"partial");
    assert!(remote.read_buffer.capacity() > READ_BUFFER_SHRINK_THRESHOLD);

    let line = remote
        .take_buffered_line()
        .expect("large buffered line should be returned");
    assert_eq!(line.len(), large_len);
    assert_eq!(remote.read_buffer, b"{\"partial");
    assert!(
        remote.read_buffer.capacity() <= READ_BUFFER_RETAIN_CAPACITY,
        "read_buffer should shrink after a large line drains, capacity={}",
        remote.read_buffer.capacity()
    );
}

/// Steady-state streaming buffers (small capacity) must never shrink, so
/// normal traffic does not thrash between grow and shrink reallocations.
#[tokio::test]
async fn take_buffered_line_keeps_capacity_for_small_buffers() {
    let mut remote = RemoteConnection::dummy();
    remote.read_buffer.reserve(32 * 1024);
    let capacity = remote.read_buffer.capacity();
    remote.read_buffer.extend_from_slice(b"hello\n");

    let line = remote
        .take_buffered_line()
        .expect("buffered line should be returned");
    assert_eq!(line, b"hello");
    assert_eq!(
        remote.read_buffer.capacity(),
        capacity,
        "small read_buffer must retain its capacity"
    );
}

/// While a large backlog is still buffered (buffer mostly full), capacity
/// is retained so draining the remaining lines does not reallocate. Only
/// once the backlog empties out does the buffer shrink.
#[tokio::test]
async fn take_buffered_line_keeps_capacity_while_backlog_remains() {
    let mut remote = RemoteConnection::dummy();
    let line_len = 1024 * 1024;
    for _ in 0..3 {
        let start = remote.read_buffer.len();
        remote.read_buffer.resize(start + line_len, b'y');
        remote.read_buffer.push(b'\n');
    }
    let capacity = remote.read_buffer.capacity();

    let first = remote
        .take_buffered_line()
        .expect("first buffered line should be returned");
    assert_eq!(first.len(), line_len);
    // The intent is allocation *stability* while a backlog remains, not
    // byte-identical capacity. `split_off` rebuilds the tail buffer, so a
    // large-backlog drain legitimately reallocates from the original
    // capacity to the retain floor; what must not happen is shrinking below
    // that floor, which would force a reallocation on the next line.
    assert!(
        remote.read_buffer.capacity() >= READ_BUFFER_RETAIN_CAPACITY,
        "capacity must stay at or above the retain floor while a backlog \
             remains buffered, capacity={}",
        remote.read_buffer.capacity()
    );
    assert!(
        remote.read_buffer.capacity() <= capacity + READ_BUFFER_RETAIN_CAPACITY,
        "a large-backlog drain must not regrow the buffer, capacity={}",
        remote.read_buffer.capacity()
    );

    remote
        .take_buffered_line()
        .expect("second buffered line should be returned");
    remote
        .take_buffered_line()
        .expect("third buffered line should be returned");
    assert!(
        remote.read_buffer.capacity() <= READ_BUFFER_RETAIN_CAPACITY,
        "read_buffer should shrink once the backlog drains, capacity={}",
        remote.read_buffer.capacity()
    );
}

#[test]
fn remote_protocol_frame_limit_rejects_oversize_and_overflow() {
    assert!(!remote_protocol_frame_exceeds_limit(
        MAX_REMOTE_PROTOCOL_FRAME_BYTES - 1,
        1,
    ));
    assert!(remote_protocol_frame_exceeds_limit(
        MAX_REMOTE_PROTOCOL_FRAME_BYTES,
        1,
    ));
    assert!(remote_protocol_frame_exceeds_limit(usize::MAX, 1));
}
