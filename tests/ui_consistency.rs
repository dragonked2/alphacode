//! GUI <-> TUI consistency invariants for the shared session/render types.
//!
//! Both user surfaces are built on the same types from
//! `alphacode_session_types`, but they consume them differently:
//!
//! - The TUI holds the Rust values directly (the session picker stores a
//!   `SessionStatus`; remote server events carry `RenderedImage` values
//!   into the transcript).
//! - The GUI holds the JSON form: sessions are persisted and exchanged as
//!   serde JSON (`Session.status`), and the GUI bridge converts
//!   `RenderedImage` values with `serde_json::to_value` for the frontend.
//!
//! If the serde representation of these types drifts (a renamed variant, a
//! changed tag, a dropped field), the two surfaces silently disagree about
//! the same session: the TUI keeps working on the Rust value while the GUI
//! and every stored session see a different — or unreadable — status/image.
//! These tests pin the exact wire representation both surfaces share, plus
//! the `SessionStatus` display contract the TUI renders from, so that drift
//! fails here instead of reaching users.
//!
//! Run with: `cargo test --test ui_consistency`

use alphacode::alphacode_session_types::{
    RenderedImage, RenderedImageAnchor, RenderedImageSource, SessionStatus,
};

fn all_statuses() -> Vec<SessionStatus> {
    vec![
        SessionStatus::Active,
        SessionStatus::Closed,
        SessionStatus::Crashed {
            message: Some("process gone".to_string()),
        },
        SessionStatus::Crashed { message: None },
        SessionStatus::Reloaded,
        SessionStatus::Compacted,
        SessionStatus::RateLimited,
        SessionStatus::Error {
            message: "provider refused".to_string(),
        },
    ]
}

#[test]
fn session_status_wire_format_is_pinned_and_round_trips() {
    // Exact JSON for every variant, as persisted in `Session.status` and
    // exchanged with non-Rust consumers. A serde rename on any variant
    // changes one of these strings and breaks stored/GUI sessions.
    let pinned = [
        (SessionStatus::Active, "\"Active\""),
        (SessionStatus::Closed, "\"Closed\""),
        (
            SessionStatus::Crashed {
                message: Some("process gone".to_string()),
            },
            "{\"Crashed\":{\"message\":\"process gone\"}}",
        ),
        (
            SessionStatus::Crashed { message: None },
            "{\"Crashed\":{\"message\":null}}",
        ),
        (SessionStatus::Reloaded, "\"Reloaded\""),
        (SessionStatus::Compacted, "\"Compacted\""),
        (SessionStatus::RateLimited, "\"RateLimited\""),
        (
            SessionStatus::Error {
                message: "provider refused".to_string(),
            },
            "{\"Error\":{\"message\":\"provider refused\"}}",
        ),
    ];
    for (status, expected_json) in pinned {
        let json = serde_json::to_string(&status).expect("status serializes");
        assert_eq!(json, expected_json, "wire format drifted for {status:?}");
        let decoded: SessionStatus =
            serde_json::from_str(&json).expect("own wire format must deserialize");
        assert_eq!(decoded, status, "status must round-trip through JSON");
    }
}

#[test]
fn session_status_display_labels_are_unique_and_detail_carries_the_message() {
    // The TUI renders `display()` as the human label for a status; two
    // variants sharing a label would make distinct session states
    // indistinguishable in the picker/history surfaces.
    let statuses = all_statuses();
    let mut labels: Vec<&'static str> = statuses.iter().map(SessionStatus::display).collect();
    assert!(
        labels.iter().all(|label| !label.is_empty()),
        "every status needs a display label: {labels:?}"
    );
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(
        labels.len(),
        // Crashed appears twice in `all_statuses` (with/without a message)
        // and shares one label, so 8 values carry 7 distinct labels.
        7,
        "display labels must be unique per variant"
    );

    // `detail()` is how surfaces recover the failure text: exactly the two
    // message-carrying variants expose it, and it is the stored message.
    for status in &statuses {
        match status {
            SessionStatus::Crashed { message } => {
                assert_eq!(status.detail(), message.as_deref())
            }
            SessionStatus::Error { message } => {
                assert_eq!(status.detail(), Some(message.as_str()))
            }
            _ => assert_eq!(status.detail(), None, "{status:?} has no detail"),
        }
    }

    // A freshly created session is Active on every surface.
    assert_eq!(SessionStatus::default(), SessionStatus::Active);
}

#[test]
fn rendered_image_wire_format_is_pinned_and_round_trips() {
    // The GUI receives `RenderedImage` as JSON (`serde_json::to_value` in
    // the GUI bridge) while the TUI consumes the Rust value; both must see
    // the same tagged `kind` for the source and the anchor, or the GUI
    // places images differently from the TUI transcript.
    let image = RenderedImage {
        media_type: "image/png".to_string(),
        data: "aGVsbG8=".to_string(),
        label: Some("screenshot".to_string()),
        source: RenderedImageSource::ToolResult {
            tool_name: "bash".to_string(),
        },
        anchor: Some(RenderedImageAnchor::ToolCall {
            id: "call-1".to_string(),
        }),
    };
    let value = serde_json::to_value(&image).expect("image serializes");
    assert_eq!(value["source"]["kind"], "tool_result");
    assert_eq!(value["source"]["tool_name"], "bash");
    assert_eq!(value["anchor"]["kind"], "tool_call");
    assert_eq!(value["anchor"]["id"], "call-1");
    let decoded: RenderedImage =
        serde_json::from_value(value).expect("own wire format must deserialize");
    assert_eq!(decoded, image, "image must round-trip through JSON");

    // The remaining source/anchor tags the frontend switches on.
    let sources = [
        (RenderedImageSource::UserInput, "\"user_input\""),
        (
            RenderedImageSource::Other {
                role: "assistant".to_string(),
            },
            "\"other\"",
        ),
    ];
    for (source, expected_kind) in sources {
        let value = serde_json::to_value(&source).expect("source serializes");
        assert_eq!(
            value["kind"].to_string(),
            expected_kind,
            "source tag drifted for {source:?}"
        );
        assert_eq!(
            serde_json::from_value::<RenderedImageSource>(value).expect("source deserializes"),
            source
        );
    }
    let anchor = RenderedImageAnchor::UserPrompt { ordinal: 2 };
    let value = serde_json::to_value(&anchor).expect("anchor serializes");
    assert_eq!(value["kind"], "user_prompt");
    assert_eq!(value["ordinal"], 2);
    assert_eq!(
        serde_json::from_value::<RenderedImageAnchor>(value).expect("anchor deserializes"),
        anchor
    );

    // An unanchored image omits the field entirely instead of sending a
    // null the frontend would have to special-case.
    let unanchored = RenderedImage {
        anchor: None,
        ..image
    };
    let value = serde_json::to_value(&unanchored).expect("image serializes");
    assert!(
        value.get("anchor").is_none(),
        "anchor must be skipped when None, got: {value}"
    );
}
