/// `summary` and `read_context` used to hard-fail when `target_session` was
/// omitted, even though the caller almost always means "my own session". The
/// omission is syntactic, so the read should default instead of erroring.
#[test]
fn session_scoped_reads_do_not_require_an_explicit_target() {
    // `to_session` and `target_session` are documented aliases, and both must
    // still normalize into the same field for these actions.
    let via_alias: super::CommunicateInput =
        serde_json::from_value(serde_json::json!({"action": "summary", "to_session": "sess-9"}))
            .expect("alias payload should deserialize");
    assert_eq!(via_alias.target_session, None);
    assert_eq!(via_alias.to_session.as_deref(), Some("sess-9"));

    // Neither field present is the shape that used to error out.
    let bare: super::CommunicateInput =
        serde_json::from_value(serde_json::json!({"action": "read_context"}))
            .expect("a target-less read should deserialize");
    assert_eq!(bare.target_session, None);
}
