use super::*;

fn event(
    name: &str,
    seq: i64,
    reply_to: Option<&str>,
    status: Option<&str>,
    text: &str,
) -> serde_json::Value {
    let mut payload = serde_json::json!({ "display_text": text });
    if let Some(status) = status {
        payload["status"] = serde_json::Value::String(status.to_string());
    }
    if let Some(reply_to) = reply_to {
        payload["reply_to_message_id"] = serde_json::Value::String(reply_to.to_string());
    }
    let mut value = serde_json::json!({
        "event_name": name,
        "seq": seq,
        "payload": payload,
    });
    if let Some(reply_to) = reply_to {
        value["reply_to_message_id"] = serde_json::Value::String(reply_to.to_string());
    }
    value
}

#[test]
fn completed_assistant_reply_is_accepted() {
    let ev = event("message.assistant", 10, None, Some("completed"), "hello");
    assert_eq!(assistant_reply_text(&ev, 5).as_deref(), Some("hello"));
}

#[test]
fn reply_at_or_before_baseline_is_rejected() {
    let ev = event("message.assistant", 5, None, Some("completed"), "stale");
    assert_eq!(assistant_reply_text(&ev, 5), None);
}

#[test]
fn self_referential_proactive_push_is_rejected() {
    let ev = event(
        "message.assistant",
        11,
        Some("msg-1"),
        Some("completed"),
        "push",
    );
    assert_eq!(assistant_reply_text(&ev, 5), None);
}

#[test]
fn in_progress_reply_without_status_is_rejected() {
    // A reply still streaming has truncated text and no status yet.
    let ev = event("message.assistant", 12, None, None, "partial");
    assert_eq!(assistant_reply_text(&ev, 5), None);
}

#[test]
fn non_assistant_event_is_rejected() {
    let ev = event("message.user", 12, None, Some("completed"), "hi");
    assert_eq!(assistant_reply_text(&ev, 5), None);
}

#[test]
fn empty_text_is_rejected() {
    let ev = event("message.assistant", 12, None, Some("completed"), "");
    assert_eq!(assistant_reply_text(&ev, 5), None);
}

// -- mock gateway -----------------------------------------------------
//
// The tests below run the real client against a one-shot mock gateway
// on an ephemeral localhost port: a real WebSocket accept and a real
// Noise_XX handshake (responder side), so the failure modes exercised
// are the ones production hits — a garbage handshake reply, a peer
// that never answers, and transport frames that are malformed at each
// layer (ciphertext, frame encoding, chunk header).

type MockWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn spawn_mock_gateway<F, Fut>(handler: F) -> String
where
    F: FnOnce(MockWs) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mock listener binds");
    let addr = listener.local_addr().expect("mock listener addr");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("mock accept");
        let ws = tokio_tungstenite::accept_async(stream)
            .await
            .expect("mock websocket accept");
        handler(ws).await;
    });
    format!("ws://{addr}/v1/noise?vm_id=test-vm&auth_token=test")
}

async fn next_mock_binary(ws: &mut MockWs) -> Vec<u8> {
    loop {
        match ws
            .next()
            .await
            .expect("mock stream open")
            .expect("mock message")
        {
            WsMessage::Binary(data) => return data.to_vec(),
            WsMessage::Ping(payload) => {
                ws.send(WsMessage::Pong(payload)).await.ok();
            }
            _ => continue,
        }
    }
}

/// The responder half of the Noise_XX handshake; returns the transport
/// state for encrypting server -> client frames. The stateful
/// transport manages the nonce sequence itself (starting where the
/// client's receive counter starts), so no nonce is ever written out
/// by hand in the mock.
async fn mock_server_handshake(ws: &mut MockWs) -> snow::TransportState {
    let private: [u8; 32] = rand::random();
    let mut handshake = super::super::noise::builder()
        .expect("noise builder")
        .local_private_key(&private)
        .expect("responder key")
        .build_responder()
        .expect("responder builds");
    let mut buf = vec![0u8; MAX_NOISE_MESSAGE];
    let first = next_mock_binary(ws).await;
    handshake
        .read_message(&first, &mut buf)
        .expect("handshake message 1");
    let len = handshake
        .write_message(&[], &mut buf)
        .expect("handshake message 2");
    ws.send(WsMessage::Binary(buf[..len].to_vec().into()))
        .await
        .expect("send handshake message 2");
    let third = next_mock_binary(ws).await;
    handshake
        .read_message(&third, &mut buf)
        .expect("handshake message 3");
    handshake.into_transport_mode().expect("transport mode")
}

fn mock_encrypt(transport: &mut snow::TransportState, plaintext: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; plaintext.len() + 64];
    let len = transport
        .write_message(plaintext, &mut out)
        .expect("mock encrypt");
    out.truncate(len);
    out
}

#[tokio::test]
async fn stream_chat_submits_once_and_recovers_the_completed_reply() {
    let history_path = "/chat/history?limit=1&session_id=side-chat";
    let url = spawn_mock_gateway(move |mut ws| async move {
            let mut transport = mock_server_handshake(&mut ws).await;
            let assistant = |seq, content| {
                serde_json::json!({
                    "event_name": "message.assistant",
                    "seq": seq,
                    "payload": {"status": "completed", "display_text": "", "content": content},
                })
            };
            for (verb, path, response) in [
                ("GET", history_path, serde_json::json!({"chat_events": [assistant(7, "Old reply")]})),
                (
                    "POST",
                    "/chat/stream",
                    serde_json::json!({"event_name": "delta.text_append", "text": "New "}),
                ),
                (
                    "GET",
                    "/chat/history?limit=20&session_id=side-chat",
                    serde_json::json!({"chat_events": [assistant(7, "Old reply"), assistant(8, "New reply")]}),
                ),
            ] {
                let cipher = next_mock_binary(&mut ws).await;
                let mut plain = vec![0; cipher.len()];
                let len = transport.read_message(&cipher, &mut plain).unwrap();
                let wire = NoiseTransportFrame::decode(&plain[..len]).unwrap();
                let envelope = ServiceRequest::decode(wire.payload.as_slice()).unwrap();
                let frame = ServiceFrame::decode(envelope.payload.as_slice()).unwrap();
                let request = frame.request.unwrap();
                assert_eq!(envelope.service, SERVICE_DAEMON);
                assert_eq!(request.verb, verb);
                assert_eq!(request.path, path);
                if verb == "POST" {
                    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                    assert_eq!(body["session_id"], "side-chat");
                    assert_eq!(body["items"][0]["text"], "Hello Muse");
                }
                let response = ServiceFrame {
                    stream_id: frame.stream_id,
                    response: Some(crate::alphacode_muse::proto::ApplicationResponse {
                        status: 200,
                        body: serde_json::to_vec(&response).unwrap(),
                        end_body: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let wire = NoiseTransportFrame {
                    total_chunks: 1,
                    payload: ServiceResponse { payload: response.encode_to_vec() }.encode_to_vec(),
                    ..Default::default()
                };
                ws.send(WsMessage::Binary(mock_encrypt(&mut transport, &wire.encode_to_vec()).into()))
                    .await
                    .unwrap();
            }
        })
        .await;
    let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
        .await
        .unwrap();
    let baseline = gateway.history_baseline(Some("side-chat")).await.unwrap();
    assert_eq!(baseline, 7);
    let mut stream = gateway
        .stream_chat("Hello Muse", "side-chat", baseline, Duration::from_secs(3))
        .await
        .unwrap();
    let delta = stream.events.recv().await.unwrap().unwrap();
    assert_eq!(delta.text_delta(), Some("New "));
    let completed = stream.events.recv().await.unwrap().unwrap();
    assert_eq!(
        completed.message_done_status(),
        Some(("completed", "New reply".to_string()))
    );
    assert!(stream.events.recv().await.is_none());
}

/// Connect a real client to a mock that completes the handshake and
/// then sends one crafted frame; returns the client's read_frame error.
async fn read_frame_error_after(frame: Vec<u8>) -> String {
    let url = spawn_mock_gateway(move |mut ws| async move {
        let mut transport = mock_server_handshake(&mut ws).await;
        let cipher = mock_encrypt(&mut transport, &frame);
        ws.send(WsMessage::Binary(cipher.into()))
            .await
            .expect("send frame");
        // Keep the socket open until the client has read the frame.
        tokio::time::sleep(Duration::from_millis(500)).await;
    })
    .await;
    let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
        .await
        .expect("client connects to the mock gateway");
    let err = gateway
        .read_frame(Instant::now() + Duration::from_secs(5))
        .await
        .expect_err("the crafted frame must fail");
    format!("{err:#}")
}

#[tokio::test]
async fn handshake_failure_against_a_garbage_reply_is_an_error() {
    let url = spawn_mock_gateway(|mut ws| async move {
        // Not a Noise handshake message at all.
        ws.send(WsMessage::Binary(vec![0xFF; 32].into()))
            .await
            .expect("send garbage");
        tokio::time::sleep(Duration::from_millis(500)).await;
    })
    .await;
    let err = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
        .await
        .err()
        .expect("a garbage handshake reply must fail the connect");
    assert!(
        format!("{err:#}").contains("Noise handshake"),
        "unexpected error: {err:#}"
    );
}

#[tokio::test]
async fn handshake_timeout_against_a_silent_peer_is_an_error() {
    let url = spawn_mock_gateway(|mut ws| async move {
        // Read the client's first handshake message, then never answer.
        let _ = next_mock_binary(&mut ws).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let err = MuseGateway::connect_at(&url, "test-vm", Duration::from_millis(300))
        .await
        .err()
        .expect("a silent peer must time the handshake out");
    assert!(
        format!("{err:#}").contains("handshake timed out"),
        "unexpected error: {err:#}"
    );
}

#[tokio::test]
async fn malformed_transport_frame_is_an_error() {
    // Valid Noise encryption around bytes that are not a prost frame.
    let error = read_frame_error_after(vec![0xFF, 0xFF, 0xFF]).await;
    assert!(
        error.contains("Malformed Noise transport frame"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn out_of_range_chunk_header_is_an_error() {
    let frame = NoiseTransportFrame {
        chunk_id: 7,
        chunk_index: 0,
        total_chunks: MAX_TOTAL_CHUNKS + 1,
        payload: vec![1],
    }
    .encode_to_vec();
    let error = read_frame_error_after(frame).await;
    assert!(
        error.contains("out-of-range chunked frame"),
        "unexpected error: {error}"
    );

    let frame = NoiseTransportFrame {
        chunk_id: 7,
        chunk_index: 5,
        total_chunks: 2,
        payload: vec![1],
    }
    .encode_to_vec();
    let error = read_frame_error_after(frame).await;
    assert!(
        error.contains("out-of-range chunked frame"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn malformed_ciphertext_is_an_error() {
    let url = spawn_mock_gateway(|mut ws| async move {
        let _transport = mock_server_handshake(&mut ws).await;
        // Not a Noise transport message: decryption must fail.
        ws.send(WsMessage::Binary(vec![0xAB; 64].into()))
            .await
            .expect("send garbage ciphertext");
        tokio::time::sleep(Duration::from_millis(500)).await;
    })
    .await;
    let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
        .await
        .expect("client connects to the mock gateway");
    let err = gateway
        .read_frame(Instant::now() + Duration::from_secs(5))
        .await
        .expect_err("garbage ciphertext must fail");
    assert!(
        format!("{err:#}").contains("Noise transport decrypt failed"),
        "unexpected error: {err:#}"
    );
}

#[test]
fn gateway_noise_url_carries_percent_encoded_credentials_in_query() {
    // W-20 regression pin: the upstream protocol requires the token in
    // the query string (see `gateway_noise_url`'s comment). This test
    // proves the URL's *format* — scheme, host, path, parameter names,
    // and percent-encoding of both values — and nothing more: it does
    // not (and cannot, from here) prove the URL is never logged at a
    // call site. That half of the exception is a code-review rule
    // stated on the builder; this builder is the only place the token
    // is formatted into a URL.
    let url = gateway_noise_url("vm 1/x", "tok en/?");
    assert_eq!(
        url,
        format!(
            "wss://{}/v1/noise?vm_id=vm%201%2Fx&auth_token=tok%20en%2F%3F",
            auth::GATEWAY_HOST
        )
    );
    // A token with no reserved characters passes through unchanged.
    let url = gateway_noise_url("vm-1", "abc123");
    assert!(url.ends_with("?vm_id=vm-1&auth_token=abc123"), "{url}");
}

#[test]
fn percent_encoding_matches_query_expectations() {
    assert_eq!(urlencoding_encode("a b/c"), "a%20b%2Fc");
    assert_eq!(urlencoding_encode("safe-._~"), "safe-._~");
}

#[test]
fn subscription_events_are_parsed_and_classified() {
    let text = parse_event(
        br#"{"event_name":"delta.text_append","seq":7,"message_id":"m1","text":"Hel"}"#,
    )
    .expect("text delta parsed");
    assert_eq!(text.event_name, "delta.text_append");
    assert_eq!(text.seq, 7);
    assert_eq!(text.text_delta(), Some("Hel"));
    assert!(text.tool().is_none());

    let tool = parse_event(
            br#"{"event_name":"delta.tool_start","seq":8,"message_id":"m1","name":"bash","tool_type":"shell"}"#,
        )
        .expect("tool event parsed");
    assert_eq!(tool.tool(), Some(("bash", "shell", "running")));

    let done = parse_event(
            br#"{"event_name":"delta.message_done","seq":9,"message_id":"m1","status":"completed","display_text":"Hello"}"#,
        )
        .expect("done event parsed");
    assert_eq!(
        done.message_done_status(),
        Some(("completed", "Hello".to_string()))
    );
    assert_eq!(done.text_delta(), None);
}

#[test]
fn assistant_snapshot_requires_status_and_reads_nested_content() {
    let pending = parse_event(
        br#"{"event_name":"message.assistant","seq":7,"payload":{"display_text":"draft"}}"#,
    )
    .unwrap();
    assert_eq!(pending.message_done_status(), None);

    let proactive = parse_event(
            br#"{"event_name":"message.assistant","seq":8,"payload":{"status":"completed","reply_to_message_id":"self","display_text":"background"}}"#,
        )
        .unwrap();
    assert_eq!(proactive.message_done_status(), None);

    let done = parse_event(
            br#"{"event_name":"message.assistant","seq":9,"payload":{"status":"completed","display_text":"","content":"Final answer"}}"#,
        )
        .unwrap();
    assert_eq!(
        done.message_done_status(),
        Some(("completed", "Final answer".to_string()))
    );
}

#[test]
fn non_object_subscription_blobs_are_skipped() {
    // Keepalives and partial frames must not be misread as events.
    assert!(parse_event(b"\n").is_none());
    assert!(parse_event(b"keepalive").is_none());
    assert!(parse_event(br#"{"seq":5}"#).is_none());
}

#[test]
fn json_stream_splitter_joins_split_and_batched_objects() {
    let mut splitter = JsonStreamSplitter::default();
    // First chunk ends mid-object and also carries a whole object.
    let mut out = splitter.push(b"{\"event_name\":\"a\"}\n{\"event_name\":\"b\",\"text\":\"x");
    assert_eq!(out.len(), 1);
    assert_eq!(
        String::from_utf8(out.pop().unwrap()).unwrap(),
        "{\"event_name\":\"a\"}"
    );
    // Second chunk completes the split object and adds one more.
    let out = splitter.push(b"yz\"}{\"event_name\":\"c\"}");
    let joined: Vec<String> = out
        .iter()
        .map(|raw| String::from_utf8(raw.clone()).unwrap())
        .collect();
    assert_eq!(
        joined,
        vec![
            "{\"event_name\":\"b\",\"text\":\"xyz\"}".to_string(),
            "{\"event_name\":\"c\"}".to_string(),
        ]
    );
}

#[test]
fn json_stream_splitter_ignores_braces_inside_strings() {
    let mut splitter = JsonStreamSplitter::default();
    let out = splitter.push(br#"{"text":"a } b { c","event_name":"d"}"#);
    assert_eq!(out.len(), 1);
    let parsed = parse_event(&out[0]).expect("parsed");
    assert_eq!(parsed.text_delta(), None);
    assert_eq!(parsed.event_name, "d");
}

#[test]
fn oversized_payload_is_split_into_noise_sized_chunks() {
    // Regression: a single protobuf frame larger than one Noise message
    // used to make `snow::write_message` fail with `Error::Input`
    // ("Noise transport encrypt failed: input error"). Every chunk, once
    // wrapped in a NoiseTransportFrame, must still fit one Noise message.
    let payload = vec![0xABu8; SEND_CHUNK_SIZE * 2 + 123];
    let chunks = split_payload(&payload);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), payload.len());

    for (index, chunk) in chunks.iter().enumerate() {
        let frame = NoiseTransportFrame {
            chunk_id: 7,
            chunk_index: index as u32,
            total_chunks: chunks.len() as u32,
            payload: chunk.to_vec(),
        };
        let encoded = frame.encode_to_vec();
        assert!(
            encoded.len() <= MAX_NOISE_PLAINTEXT,
            "chunk {index} encodes to {} bytes, over the {} byte limit",
            encoded.len(),
            MAX_NOISE_PLAINTEXT
        );
    }
}

#[test]
fn small_and_empty_payloads_stay_single_frame() {
    assert_eq!(split_payload(b"tiny").len(), 1);
    let empty = split_payload(b"");
    assert_eq!(empty.len(), 1);
    assert!(empty[0].is_empty());
}

#[test]
fn chunked_payload_reassembles_in_order() {
    // Mirrors `read_frame`'s reassembly: index frames by chunk_index and
    // join in order.
    let payload: Vec<u8> = (0..(SEND_CHUNK_SIZE + 500))
        .map(|i| (i % 251) as u8)
        .collect();
    let chunks = split_payload(&payload);
    assert_eq!(chunks.len(), 2);
    let joined: Vec<u8> = chunks.concat();
    assert_eq!(joined, payload);
}
