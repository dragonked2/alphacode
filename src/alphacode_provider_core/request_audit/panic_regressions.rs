use super::*;

#[test]
fn session_pseudonyms_are_stable_and_separate_without_exposing_ids() {
    let first = audit_session_id("session-one");
    assert_eq!(first, audit_session_id("session-one"));
    assert_ne!(first, audit_session_id("session-two"));
    assert_eq!(first.len(), 64);
    assert!(!first.contains("session"));
}
