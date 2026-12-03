use super::TaskGraphNodeSpec;

fn parse(value: &str) -> TaskGraphNodeSpec {
    serde_json::from_str(value).expect("node spec should deserialize")
}

#[test]
fn priority_accepts_numbers_numeric_strings_and_labels() {
    // The schema says integer, and a number must keep working.
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":3}"#).priority,
        3
    );
    // Models routinely emit numbers as strings.
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":"2"}"#).priority,
        2
    );
    // "high" is the natural word; it must rank first rather than fail.
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":"high"}"#).priority,
        0
    );
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":"MEDIUM"}"#).priority,
        1
    );
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":"low"}"#).priority,
        2
    );
}

#[test]
fn priority_defaults_to_zero_when_absent_or_null() {
    assert_eq!(parse(r#"{"id":"a","content":"x"}"#).priority, 0);
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":null}"#).priority,
        0
    );
    assert_eq!(
        parse(r#"{"id":"a","content":"x","priority":""}"#).priority,
        0
    );
}

#[test]
fn priority_rejects_values_with_no_rank_meaning() {
    // A word that is neither a label nor a number should still be an error:
    // silently guessing a rank would hide a real mistake.
    let error = serde_json::from_str::<TaskGraphNodeSpec>(
        r#"{"id":"a","content":"x","priority":"sometime"}"#,
    )
    .expect_err("unknown label should not deserialize");
    assert!(error.to_string().contains("priority"), "{error}");
}

#[test]
fn label_ranks_match_the_plan_crate() {
    // Wire ranks and plan ranks must agree, or a node labelled "high" would
    // schedule behind a numeric one.
    for (label, expected) in [
        ("high", 0u8),
        ("urgent", 0),
        ("medium", 1),
        ("normal", 1),
        ("low", 2),
    ] {
        assert_eq!(
            crate::alphacode_plan::priority_rank(label),
            expected,
            "{label}"
        );
        let spec = parse(&format!(
            r#"{{"id":"a","content":"x","priority":"{label}"}}"#
        ));
        assert_eq!(spec.priority, expected, "{label}");
    }
}

#[test]
fn explicit_zero_priority_is_still_skipped_when_serializing() {
    // The wire keeps payloads small by omitting a zero rank; this must not
    // change now that a label can produce the same value.
    let spec = parse(r#"{"id":"a","content":"x","priority":"high"}"#);
    let json = serde_json::to_string(&spec).expect("serialize");
    assert!(!json.contains("priority"), "{json}");
}
