use super::*;

#[test]
fn every_checked_assignment_pattern_targets_only_its_declared_key() {
    for (((key, _), detection), redaction) in ASSIGNMENT_KEY_TYPES
        .iter()
        .zip(ASSIGNMENT_DETECTION_REGEXES.iter())
        .zip(ASSIGNMENT_REDACTION_REGEXES.iter())
    {
        let input = format!("  {key} = super-secret\n");
        assert!(detection.is_match(&input), "{key}");
        let redacted = redaction.replace_all(&input, "${1}[REDACTED]");
        assert_eq!(redacted, format!("  {key} = [REDACTED]\n"));
        assert!(!detection.is_match(&format!("UNRELATED_{key} = super-secret")));
    }
}
