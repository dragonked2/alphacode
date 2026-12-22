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

#[test]
fn spawn_action_aliases_and_label_default() {
    // Regression: action="launch" was rejected by enum preflight before
    // the tool's alias canonicalization could run, and a spawn without
    // label hard-failed although the label is display text only.
    assert_eq!(super::canonical_swarm_action("launch"), "spawn");
    assert_eq!(super::canonical_swarm_action(" Launch_Agent "), "spawn");
    assert_eq!(super::canonical_swarm_action("delegate"), "spawn");
    assert_eq!(super::canonical_swarm_action("spawn"), "spawn");

    let no_label: super::CommunicateInput = serde_json::from_value(
        serde_json::json!({"action": "spawn", "prompt": "audit the upload handler for bypasses please now"}),
    )
    .expect("spawn without label deserializes");
    assert_eq!(
        no_label.spawn_label(),
        "audit the upload handler for bypasses"
    );

    let blank_label: super::CommunicateInput =
        serde_json::from_value(serde_json::json!({"action": "spawn", "label": "  "}))
            .expect("blank label deserializes");
    assert_eq!(blank_label.spawn_label(), "worker");

    let labelled: super::CommunicateInput = serde_json::from_value(
        serde_json::json!({"action": "spawn", "label": " audit uploads ", "prompt": "x"}),
    )
    .expect("labelled spawn deserializes");
    assert_eq!(labelled.spawn_label(), "audit uploads");
}

#[test]
fn seed_node_validation_catches_duplicates_self_deps_and_cycles() {
    fn node(id: &str, deps: &[&str]) -> crate::protocol::TaskGraphNodeSpec {
        crate::protocol::TaskGraphNodeSpec {
            id: id.into(),
            content: "work".into(),
            kind: None,
            depends_on: deps.iter().map(|dep| dep.to_string()).collect(),
            priority: 0,
        }
    }
    assert!(super::validate_seed_nodes(&[node("a", &[]), node("b", &["a"])]).is_ok());
    // Dependency on a node outside the submission is allowed.
    assert!(super::validate_seed_nodes(&[node("b", &["existing"])]).is_ok());
    assert!(super::validate_seed_nodes(&[node("a", &[]), node("a", &[])]).is_err());
    assert!(super::validate_seed_nodes(&[node("a", &["a"])]).is_err());
    assert!(super::validate_seed_nodes(&[node("a", &["b"]), node("b", &["a"])]).is_err());
    assert!(super::validate_seed_nodes(&[node(" ", &[])]).is_err());
}
