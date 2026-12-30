//! Depth tests for the harness API wire protocol: every request and event
//! variant round-trips, forward-compatibility rules (unknown kinds and
//! fields) hold, malformed frames are rejected, and the NDJSON framing
//! helpers plus the blocking client behave at their boundaries.
//!
//! The schema-snapshot suite pins exact byte shapes for a few frames; this
//! file pins the *contract* across the whole surface a GUI bridge speaks.

use super::{
    API_VERSION_MAJOR, API_VERSION_MINOR, ApiEvent, ApiRequest, ClientFrame, ErrorCode, FrameError,
    HarnessClient, HistoryMessage, MAX_FRAME_BYTES, PermissionDecision, ServerFrame, SessionInfo,
    read_frame, write_frame,
};
use std::io::{BufReader, Cursor};
use std::time::Duration;

fn session() -> SessionInfo {
    SessionInfo {
        session_id: "s1".to_string(),
        working_dir: Some("/work/proj".to_string()),
        title: Some("Fix the build".to_string()),
        status: "idle".to_string(),
        transcript_bytes: Some(4096),
    }
}

fn all_requests() -> Vec<ApiRequest> {
    vec![
        ApiRequest::Hello {
            min_version: 1,
            max_version: 1,
            client: "depth-tests/1.0".to_string(),
        },
        ApiRequest::ListSessions,
        ApiRequest::CreateSession { working_dir: None },
        ApiRequest::CreateSession {
            working_dir: Some("/work/proj".to_string()),
        },
        ApiRequest::AttachSession {
            session_id: "s1".to_string(),
        },
        ApiRequest::DetachSession {
            session_id: "s1".to_string(),
        },
        ApiRequest::SendMessage {
            session_id: "s1".to_string(),
            content: "hello".to_string(),
            images: vec![],
        },
        ApiRequest::SendMessage {
            session_id: "s1".to_string(),
            content: "see attached".to_string(),
            images: vec![("image/png".to_string(), "aGVsbG8=".to_string())],
        },
        ApiRequest::Cancel {
            session_id: "s1".to_string(),
        },
        ApiRequest::SoftInterrupt {
            session_id: "s1".to_string(),
            content: "also check the tests".to_string(),
            urgent: false,
        },
        ApiRequest::SoftInterrupt {
            session_id: "s1".to_string(),
            content: "stop now".to_string(),
            urgent: true,
        },
        ApiRequest::GetHistory {
            session_id: "s1".to_string(),
        },
        ApiRequest::PeekSession {
            session_id: "s1".to_string(),
            limit: None,
        },
        ApiRequest::PeekSession {
            session_id: "s1".to_string(),
            limit: Some(20),
        },
        ApiRequest::Clear {
            session_id: "s1".to_string(),
        },
        ApiRequest::Rewind {
            session_id: "s1".to_string(),
            message_index: 3,
        },
        ApiRequest::PermissionResponse {
            session_id: "s1".to_string(),
            request_id: "p1".to_string(),
            decision: PermissionDecision::Allow,
        },
        ApiRequest::PermissionResponse {
            session_id: "s1".to_string(),
            request_id: "p2".to_string(),
            decision: PermissionDecision::AllowAlways,
        },
        ApiRequest::PermissionResponse {
            session_id: "s1".to_string(),
            request_id: "p3".to_string(),
            decision: PermissionDecision::Deny,
        },
        ApiRequest::Ping,
    ]
}

fn all_events() -> Vec<ApiEvent> {
    vec![
        ApiEvent::HelloOk {
            version: 1,
            server: "alphacode/test".to_string(),
            capabilities: vec!["sessions".to_string()],
        },
        ApiEvent::HelloOk {
            version: 1,
            server: "alphacode/test".to_string(),
            capabilities: vec![],
        },
        ApiEvent::Ok,
        ApiEvent::Error {
            code: ErrorCode::InvalidRequest,
            message: "bad frame".to_string(),
        },
        ApiEvent::Sessions {
            sessions: vec![session()],
        },
        ApiEvent::Sessions { sessions: vec![] },
        ApiEvent::Attached { session: session() },
        ApiEvent::History {
            session_id: "s1".to_string(),
            messages: vec![HistoryMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
        },
        ApiEvent::Pong,
        ApiEvent::TextDelta {
            session_id: "s1".to_string(),
            text: "partial".to_string(),
        },
        ApiEvent::ReasoningDelta {
            session_id: "s1".to_string(),
            text: "thinking".to_string(),
        },
        ApiEvent::ReasoningDone {
            session_id: "s1".to_string(),
            duration_secs: Some(1.5),
        },
        ApiEvent::ReasoningDone {
            session_id: "s1".to_string(),
            duration_secs: None,
        },
        ApiEvent::ToolStart {
            session_id: "s1".to_string(),
            call_id: "c1".to_string(),
            name: "bash".to_string(),
        },
        ApiEvent::ToolInputDelta {
            session_id: "s1".to_string(),
            call_id: "c1".to_string(),
            delta: "{\"command\":".to_string(),
        },
        ApiEvent::ToolExec {
            session_id: "s1".to_string(),
            call_id: "c1".to_string(),
            name: "bash".to_string(),
        },
        ApiEvent::ToolDone {
            session_id: "s1".to_string(),
            call_id: "c1".to_string(),
            name: "bash".to_string(),
            output: "done".to_string(),
            error: None,
        },
        ApiEvent::ToolDone {
            session_id: "s1".to_string(),
            call_id: "c1".to_string(),
            name: "bash".to_string(),
            output: String::new(),
            error: Some("exit 1".to_string()),
        },
        ApiEvent::TokenUsage {
            session_id: "s1".to_string(),
            input: 100,
            output: 50,
            cache_read_input: Some(80),
        },
        ApiEvent::TokenUsage {
            session_id: "s1".to_string(),
            input: 100,
            output: 50,
            cache_read_input: None,
        },
        ApiEvent::TurnDone {
            session_id: "s1".to_string(),
        },
        ApiEvent::BackgroundProgress {
            session_id: "s1".to_string(),
            task_id: "bg1".to_string(),
            label: "bash".to_string(),
            percent: Some(42.0),
            summary: "42% · Running tests".to_string(),
            done: false,
        },
        ApiEvent::BackgroundProgress {
            session_id: "s1".to_string(),
            task_id: "bg1".to_string(),
            label: "bash".to_string(),
            percent: None,
            summary: "finished".to_string(),
            done: true,
        },
        ApiEvent::MessageAccepted {
            session_id: "s1".to_string(),
        },
        ApiEvent::PermissionRequest {
            session_id: "s1".to_string(),
            request_id: "p1".to_string(),
            tool_name: "bash".to_string(),
            description: "run the test suite".to_string(),
        },
        ApiEvent::SessionStatus {
            session_id: "s1".to_string(),
            status: "generating".to_string(),
        },
        ApiEvent::ModelInfo {
            session_id: "s1".to_string(),
            provider: Some("example".to_string()),
            model: Some("example-model".to_string()),
        },
        ApiEvent::ModelInfo {
            session_id: "s1".to_string(),
            provider: None,
            model: None,
        },
        ApiEvent::ToolProgress {
            session_id: "s1".to_string(),
            total: 4,
            completed: 2,
            active_tool: Some("read".to_string()),
        },
        ApiEvent::MemoryWarning {
            session_id: "s1".to_string(),
            usage: 0.85,
            message: "Context 85% full".to_string(),
        },
        ApiEvent::HealthUpdate {
            rss_bytes: 123_456_789,
            threads: 12,
            open_fds: 34,
            recovery_count: 1,
        },
    ]
}

// ---------------------------------------------------------------------------
// Round-trips
// ---------------------------------------------------------------------------

#[test]
fn depth_every_request_variant_round_trips_in_a_client_frame() {
    for (index, request) in all_requests().into_iter().enumerate() {
        let frame = ClientFrame::new(index as u64 + 1, request);
        assert_eq!(frame.v, API_VERSION_MAJOR);
        let json = serde_json::to_string(&frame).unwrap();
        let back: ClientFrame = serde_json::from_str(&json).unwrap();
        assert_eq!(frame, back, "request frame did not round-trip: {json}");
        // One JSON object, no embedded newline: NDJSON framing depends on it.
        assert!(!json.contains('\n'), "{json}");
    }
}

#[test]
fn depth_every_event_variant_round_trips_in_a_server_frame() {
    for event in all_events() {
        for frame in [
            ServerFrame::event(event.clone()),
            ServerFrame::reply(9, event),
        ] {
            assert_eq!(frame.v, API_VERSION_MAJOR);
            let json = serde_json::to_string(&frame).unwrap();
            let back: ServerFrame = serde_json::from_str(&json).unwrap();
            assert_eq!(frame, back, "event frame did not round-trip: {json}");
            assert!(!json.contains('\n'), "{json}");
        }
    }
}

#[test]
fn depth_request_and_event_tags_are_snake_case() {
    let frame = ClientFrame::new(1, ApiRequest::ListSessions);
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        r#"{"v":1,"id":1,"req":"list_sessions"}"#
    );
    let frame = ServerFrame::event(ApiEvent::TurnDone {
        session_id: "s1".to_string(),
    });
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        r#"{"v":1,"ev":"turn_done","session_id":"s1"}"#
    );
    // Streaming events omit reply_to entirely rather than sending null.
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&frame).unwrap()).unwrap();
    assert!(value.get("reply_to").is_none());
}

#[test]
fn depth_optional_fields_are_omitted_not_null() {
    let frame = ClientFrame::new(2, ApiRequest::CreateSession { working_dir: None });
    let json = serde_json::to_string(&frame).unwrap();
    assert!(!json.contains("working_dir"), "{json}");

    let frame = ServerFrame::event(ApiEvent::ToolDone {
        session_id: "s1".to_string(),
        call_id: "c1".to_string(),
        name: "bash".to_string(),
        output: "ok".to_string(),
        error: None,
    });
    let json = serde_json::to_string(&frame).unwrap();
    assert!(!json.contains("\"error\""), "{json}");

    let bare_session = SessionInfo {
        session_id: "s2".to_string(),
        working_dir: None,
        title: None,
        status: "idle".to_string(),
        transcript_bytes: None,
    };
    let json = serde_json::to_string(&bare_session).unwrap();
    assert_eq!(json, r#"{"session_id":"s2","status":"idle"}"#);
    // And the omitted optionals decode back to None.
    let back: SessionInfo = serde_json::from_str(&json).unwrap();
    assert_eq!(back, bare_session);
}

#[test]
fn depth_defaulted_fields_decode_when_absent() {
    // SendMessage images, SoftInterrupt urgent, PeekSession limit, and
    // HelloOk capabilities all carry serde defaults for older clients.
    let frame: ClientFrame = serde_json::from_str(
        r#"{"v":1,"id":1,"req":"send_message","session_id":"s1","content":"hi"}"#,
    )
    .unwrap();
    assert_eq!(
        frame.request,
        ApiRequest::SendMessage {
            session_id: "s1".to_string(),
            content: "hi".to_string(),
            images: vec![],
        }
    );

    let frame: ClientFrame = serde_json::from_str(
        r#"{"v":1,"id":2,"req":"soft_interrupt","session_id":"s1","content":"wait"}"#,
    )
    .unwrap();
    assert_eq!(
        frame.request,
        ApiRequest::SoftInterrupt {
            session_id: "s1".to_string(),
            content: "wait".to_string(),
            urgent: false,
        }
    );

    let frame: ClientFrame =
        serde_json::from_str(r#"{"v":1,"id":3,"req":"peek_session","session_id":"s1"}"#).unwrap();
    assert_eq!(
        frame.request,
        ApiRequest::PeekSession {
            session_id: "s1".to_string(),
            limit: None,
        }
    );

    let frame: ServerFrame =
        serde_json::from_str(r#"{"v":1,"ev":"hello_ok","version":1,"server":"alphacode/test"}"#)
            .unwrap();
    assert_eq!(
        frame.event,
        ApiEvent::HelloOk {
            version: 1,
            server: "alphacode/test".to_string(),
            capabilities: vec![],
        }
    );
}

// ---------------------------------------------------------------------------
// Forward compatibility and version negotiation surface
// ---------------------------------------------------------------------------

#[test]
fn depth_unknown_request_and_event_kinds_decode_as_unknown() {
    let frame: ClientFrame =
        serde_json::from_str(r#"{"v":1,"id":4,"req":"teleport_session","where":"mars"}"#).unwrap();
    assert_eq!(frame.request, ApiRequest::Unknown);
    assert_eq!(frame.id, 4);

    let frame: ServerFrame =
        serde_json::from_str(r#"{"v":1,"reply_to":4,"ev":"quantum_delta","payload":[1,2]}"#)
            .unwrap();
    assert_eq!(frame.event, ApiEvent::Unknown);
    assert_eq!(frame.reply_to, Some(4));

    // Unknown re-serializes to a tag that decodes as Unknown again, so a
    // proxy forwarding it cannot invent a real request.
    let json = serde_json::to_string(&ClientFrame::new(5, ApiRequest::Unknown)).unwrap();
    let back: ClientFrame = serde_json::from_str(&json).unwrap();
    assert_eq!(back.request, ApiRequest::Unknown);
}

#[test]
fn depth_unknown_fields_are_ignored_everywhere() {
    let frame: ClientFrame = serde_json::from_str(
        r#"{"v":1,"id":6,"req":"ping","future_flag":true,"trace":{"span":1}}"#,
    )
    .unwrap();
    assert_eq!(frame.request, ApiRequest::Ping);

    let frame: ServerFrame = serde_json::from_str(
        r#"{"v":1,"ev":"sessions","sessions":[{"session_id":"s1","status":"idle","mood":"calm"}]}"#,
    )
    .unwrap();
    match frame.event {
        ApiEvent::Sessions { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].session_id, "s1");
            assert_eq!(sessions[0].working_dir, None);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn depth_version_fields_are_carried_not_validated_by_serde() {
    // Negotiation is the handshake's job; the frame types must faithfully
    // carry whatever version a peer sent so the server can reject it with
    // UnsupportedVersion instead of a parse error.
    assert_eq!(API_VERSION_MAJOR, 1);
    let frame: ClientFrame = serde_json::from_str(
        r#"{"v":99,"id":1,"req":"hello","min_version":2,"max_version":3,"client":"future/9"}"#,
    )
    .unwrap();
    assert_eq!(frame.v, 99);
    assert_eq!(
        frame.request,
        ApiRequest::Hello {
            min_version: 2,
            max_version: 3,
            client: "future/9".to_string(),
        }
    );
    // Even an inverted range decodes; rejecting it is negotiation logic.
    let frame: ClientFrame = serde_json::from_str(
        r#"{"v":1,"id":2,"req":"hello","min_version":5,"max_version":1,"client":"odd/1"}"#,
    )
    .unwrap();
    assert!(matches!(frame.request, ApiRequest::Hello { .. }));
    // The minor version exists for additive negotiation and starts at 0.
    assert_eq!(API_VERSION_MINOR, 0);
}

#[test]
fn depth_permission_decision_and_error_code_spellings() {
    for (decision, spelling) in [
        (PermissionDecision::Allow, "\"allow\""),
        (PermissionDecision::AllowAlways, "\"allow_always\""),
        (PermissionDecision::Deny, "\"deny\""),
    ] {
        assert_eq!(serde_json::to_string(&decision).unwrap(), spelling);
        let back: PermissionDecision = serde_json::from_str(spelling).unwrap();
        assert_eq!(back, decision);
    }
    // A decision the protocol does not define is a hard parse error, not
    // a silent default: guessing at a permission answer is never safe.
    assert!(serde_json::from_str::<PermissionDecision>("\"maybe\"").is_err());
    assert!(serde_json::from_str::<PermissionDecision>("true").is_err());

    for (code, spelling) in [
        (ErrorCode::UnsupportedVersion, "\"unsupported_version\""),
        (ErrorCode::UnknownRequest, "\"unknown_request\""),
        (ErrorCode::UnknownSession, "\"unknown_session\""),
        (ErrorCode::InvalidRequest, "\"invalid_request\""),
        (ErrorCode::Internal, "\"internal\""),
    ] {
        assert_eq!(serde_json::to_string(&code).unwrap(), spelling);
        let back: ErrorCode = serde_json::from_str(spelling).unwrap();
        assert_eq!(back, code);
    }
    assert!(serde_json::from_str::<ErrorCode>("\"teapot\"").is_err());
}

// ---------------------------------------------------------------------------
// Malformed frames
// ---------------------------------------------------------------------------

#[test]
fn depth_missing_required_fields_are_rejected() {
    for json in [
        // No version, no id, no request tag.
        r#"{"id":1,"req":"ping"}"#,
        r#"{"v":1,"req":"ping"}"#,
        r#"{"v":1,"id":1}"#,
        // Known request missing its payload field.
        r#"{"v":1,"id":1,"req":"attach_session"}"#,
        r#"{"v":1,"id":1,"req":"send_message","session_id":"s1"}"#,
        r#"{"v":1,"id":1,"req":"hello","min_version":1,"max_version":1}"#,
        r#"{"v":1,"id":1,"req":"rewind","session_id":"s1"}"#,
        r#"{"v":1,"id":1,"req":"permission_response","session_id":"s1","request_id":"p1"}"#,
    ] {
        assert!(
            serde_json::from_str::<ClientFrame>(json).is_err(),
            "must reject: {json}"
        );
    }
    for json in [
        r#"{"ev":"pong"}"#,
        r#"{"v":1}"#,
        r#"{"v":1,"ev":"text_delta","session_id":"s1"}"#,
        r#"{"v":1,"ev":"error","code":"internal"}"#,
        r#"{"v":1,"ev":"tool_done","session_id":"s1","call_id":"c1","name":"bash"}"#,
        r#"{"v":1,"ev":"health_update","rss_bytes":1,"threads":2,"open_fds":3}"#,
    ] {
        assert!(
            serde_json::from_str::<ServerFrame>(json).is_err(),
            "must reject: {json}"
        );
    }
}

#[test]
fn depth_wrong_typed_fields_are_rejected() {
    for json in [
        r#"{"v":"1","id":1,"req":"ping"}"#,
        r#"{"v":1,"id":"one","req":"ping"}"#,
        r#"{"v":1,"id":-1,"req":"ping"}"#,
        r#"{"v":1,"id":1,"req":"attach_session","session_id":42}"#,
        r#"{"v":1,"id":1,"req":"rewind","session_id":"s1","message_index":"3"}"#,
        r#"{"v":1,"id":1,"req":"send_message","session_id":"s1","content":"hi","images":"none"}"#,
        r#"{"v":1,"id":1,"req":7}"#,
    ] {
        assert!(
            serde_json::from_str::<ClientFrame>(json).is_err(),
            "must reject: {json}"
        );
    }
    for json in [
        r#"{"v":1,"ev":"token_usage","session_id":"s1","input":"many","output":1}"#,
        r#"{"v":1,"ev":"memory_warning","session_id":"s1","usage":"high","message":"x"}"#,
        r#"{"v":1,"reply_to":"9","ev":"pong"}"#,
        r#"{"v":1,"ev":3}"#,
    ] {
        assert!(
            serde_json::from_str::<ServerFrame>(json).is_err(),
            "must reject: {json}"
        );
    }
}

#[test]
fn depth_non_object_frames_are_rejected() {
    for json in ["", "null", "42", "\"ping\"", "[1,2,3]", "true", "{"] {
        assert!(
            serde_json::from_str::<ClientFrame>(json).is_err(),
            "must reject client frame: {json:?}"
        );
        assert!(
            serde_json::from_str::<ServerFrame>(json).is_err(),
            "must reject server frame: {json:?}"
        );
    }
}

#[test]
fn depth_unicode_and_escapes_survive_the_wire() {
    let frame = ClientFrame::new(
        1,
        ApiRequest::SendMessage {
            session_id: "s-ü".to_string(),
            content: "line one\nline \"two\" \\ tab\t emoji 🦀".to_string(),
            images: vec![],
        },
    );
    let json = serde_json::to_string(&frame).unwrap();
    assert!(
        !json.contains('\n'),
        "embedded newline broke NDJSON: {json}"
    );
    let back: ClientFrame = serde_json::from_str(&json).unwrap();
    assert_eq!(frame, back);
}

// ---------------------------------------------------------------------------
// NDJSON framing
// ---------------------------------------------------------------------------

#[test]
fn depth_write_frame_appends_exactly_one_newline() {
    let mut out: Vec<u8> = Vec::new();
    write_frame(&mut out, &ClientFrame::new(1, ApiRequest::Ping)).unwrap();
    write_frame(&mut out, &ClientFrame::new(2, ApiRequest::ListSessions)).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        text,
        "{\"v\":1,\"id\":1,\"req\":\"ping\"}\n{\"v\":1,\"id\":2,\"req\":\"list_sessions\"}\n"
    );
    // Both lines read back as the frames that were written.
    let mut reader = Cursor::new(text.into_bytes());
    let first: ClientFrame = read_frame(&mut reader).unwrap();
    let second: ClientFrame = read_frame(&mut reader).unwrap();
    assert_eq!(first.id, 1);
    assert_eq!(second.id, 2);
    assert!(matches!(
        read_frame::<_, ClientFrame>(&mut reader),
        Err(FrameError::Eof)
    ));
}

#[test]
fn depth_read_frame_tolerates_crlf_and_surrounding_space() {
    let mut reader =
        Cursor::new(b"  {\"v\":1,\"ev\":\"pong\"}  \r\n{\"v\":1,\"ev\":\"ok\"}\n".to_vec());
    let first: ServerFrame = read_frame(&mut reader).unwrap();
    assert_eq!(first.event, ApiEvent::Pong);
    let second: ServerFrame = read_frame(&mut reader).unwrap();
    assert_eq!(second.event, ApiEvent::Ok);
}

#[test]
fn depth_read_frame_reports_eof_and_json_errors_distinctly() {
    let mut empty = Cursor::new(Vec::<u8>::new());
    assert!(matches!(
        read_frame::<_, ServerFrame>(&mut empty),
        Err(FrameError::Eof)
    ));

    let mut garbage = Cursor::new(b"this is not json\n".to_vec());
    match read_frame::<_, ServerFrame>(&mut garbage) {
        Err(FrameError::Json(_)) => {}
        other => panic!("expected Json error, got {other:?}"),
    }

    // A well-formed JSON line of the wrong shape is also a Json error,
    // not EOF: the peer is speaking, just not this protocol.
    let mut wrong_shape = Cursor::new(b"{\"hello\":\"world\"}\n".to_vec());
    assert!(matches!(
        read_frame::<_, ServerFrame>(&mut wrong_shape),
        Err(FrameError::Json(_))
    ));
}

#[test]
fn depth_read_frame_accepts_a_final_line_without_newline() {
    let mut reader = Cursor::new(b"{\"v\":1,\"ev\":\"pong\"}".to_vec());
    let frame: ServerFrame = read_frame(&mut reader).unwrap();
    assert_eq!(frame.event, ApiEvent::Pong);
    assert!(matches!(
        read_frame::<_, ServerFrame>(&mut reader),
        Err(FrameError::Eof)
    ));
}

#[test]
fn depth_frame_size_limit_is_pinned() {
    // 32 MiB including the newline; peers must reconnect past it.
    assert_eq!(MAX_FRAME_BYTES, 32 * 1024 * 1024);
}

#[test]
fn depth_frame_error_display_and_conversions() {
    let io_error: FrameError = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "gone").into();
    assert!(matches!(io_error, FrameError::Io(_)));
    assert!(io_error.to_string().contains("gone"), "{io_error}");

    let json_error: FrameError = serde_json::from_str::<serde_json::Value>("{")
        .unwrap_err()
        .into();
    assert!(matches!(json_error, FrameError::Json(_)));
    assert!(json_error.to_string().contains("JSON"), "{json_error}");

    assert!(FrameError::Eof.to_string().contains("closed"));
    assert!(
        FrameError::Timeout(Duration::from_secs(3))
            .to_string()
            .contains("3s")
    );
    assert!(FrameError::TooManyUnknowns(100).to_string().contains("100"));
    // FrameError is a proper std error so callers can box it.
    let boxed: Box<dyn std::error::Error> = Box::new(FrameError::Eof);
    assert!(boxed.to_string().contains("closed"));
}

// ---------------------------------------------------------------------------
// Blocking client
// ---------------------------------------------------------------------------

fn scripted_client(server_lines: &str) -> HarnessClient<BufReader<Cursor<Vec<u8>>>, Vec<u8>> {
    HarnessClient::new(
        BufReader::new(Cursor::new(server_lines.as_bytes().to_vec())),
        Vec::new(),
    )
}

#[test]
fn depth_client_assigns_monotonic_ids_from_one() {
    let mut client = scripted_client("");
    assert_eq!(client.send(ApiRequest::Ping).unwrap(), 1);
    assert_eq!(client.send(ApiRequest::ListSessions).unwrap(), 2);
    assert_eq!(
        client
            .send(ApiRequest::AttachSession {
                session_id: "s1".to_string(),
            })
            .unwrap(),
        3
    );
}

#[test]
fn depth_client_hello_sends_the_negotiation_frame() {
    let reply = "{\"v\":1,\"reply_to\":1,\"ev\":\"hello_ok\",\"version\":1,\
                 \"server\":\"alphacode/test\",\"capabilities\":[\"sessions\"]}\n";
    let mut out: Vec<u8> = Vec::new();
    let mut client = HarnessClient::new(BufReader::new(reply.as_bytes()), &mut out);
    let frame = client.hello("depth-tests/1.0").unwrap();
    assert_eq!(frame.reply_to, Some(1));
    match frame.event {
        ApiEvent::HelloOk {
            version,
            capabilities,
            ..
        } => {
            assert_eq!(version, API_VERSION_MAJOR);
            assert_eq!(capabilities, ["sessions"]);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    // The next request after hello continues the id sequence.
    assert_eq!(client.send(ApiRequest::Ping).unwrap(), 2);
    drop(client);
    let sent = String::from_utf8(out).unwrap();
    let hello_line = sent.lines().next().unwrap();
    let sent_frame: ClientFrame = serde_json::from_str(hello_line).unwrap();
    assert_eq!(sent_frame.id, 1);
    assert_eq!(
        sent_frame.request,
        ApiRequest::Hello {
            min_version: API_VERSION_MAJOR,
            max_version: API_VERSION_MAJOR,
            client: "depth-tests/1.0".to_string(),
        }
    );
}

#[test]
fn depth_client_recv_skips_unknown_events() {
    let lines = "{\"v\":1,\"ev\":\"future_event\",\"x\":1}\n\
                 {\"v\":1,\"ev\":\"another_future_event\"}\n\
                 {\"v\":1,\"reply_to\":7,\"ev\":\"pong\"}\n";
    let mut client = scripted_client(lines);
    let frame = client.recv().unwrap();
    assert_eq!(frame.event, ApiEvent::Pong);
    assert_eq!(frame.reply_to, Some(7));
}

#[test]
fn depth_client_recv_gives_up_after_too_many_unknowns() {
    let lines = "{\"v\":1,\"ev\":\"future_event\"}\n".repeat(150);
    let mut client = scripted_client(&lines);
    match client.recv() {
        Err(FrameError::TooManyUnknowns(count)) => assert_eq!(count, 100),
        other => panic!("expected TooManyUnknowns, got {other:?}"),
    }
}

#[test]
fn depth_client_recv_with_zero_timeout_times_out_immediately() {
    let mut client = scripted_client("{\"v\":1,\"ev\":\"pong\"}\n");
    match client.recv_with_timeout(Duration::ZERO) {
        Err(FrameError::Timeout(duration)) => assert_eq!(duration, Duration::ZERO),
        other => panic!("expected Timeout, got {other:?}"),
    }
}

#[test]
fn depth_client_recv_propagates_eof() {
    let mut client = scripted_client("");
    assert!(matches!(client.recv(), Err(FrameError::Eof)));
}
