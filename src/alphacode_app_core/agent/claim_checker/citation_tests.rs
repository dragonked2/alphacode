//! Tests for the cite-the-line citation check.
//!
//! The fixture is the fabrication shape from the task-kind benchmark: a
//! review claimed a `NameError` — `row` undefined in `total_for_user`,
//! `app/reports.py` — when `row` was assigned two lines earlier in the
//! same function. A claim whose own citation refutes it must come back
//! `Contradicted`, never verified.

use super::{CitationVerdict, check_citations};
use std::path::PathBuf;

fn fixture_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "alphacode-citation-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("reports.py"),
        "def total_for_user(db, user_id):\n    row = db.fetch_one(user_id)\n    total = row.amount * 2\n    return total\n",
    )
    .unwrap();
    dir
}

#[test]
fn fabricated_nameerror_is_contradicted_by_its_own_citation() {
    let dir = fixture_dir();
    let report = "Bug: `row` is undefined in total_for_user (app/reports.py:4) — this raises NameError at runtime.";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    match &checks[0].verdict {
        CitationVerdict::Contradicted(why) => {
            assert!(why.contains("assigned at app/reports.py:2"), "{why}");
        }
        other => panic!("expected Contradicted, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn genuinely_undefined_variable_claim_is_supported() {
    let dir = fixture_dir();
    // `summary` is never assigned anywhere in the function.
    let report = "`summary` is not defined at app/reports.py:3, so the return path crashes.";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].verdict, CitationVerdict::Supported);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parameter_is_not_undefined() {
    let dir = fixture_dir();
    let report = "`user_id` is undefined (app/reports.py:2).";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    assert!(
        matches!(checks[0].verdict, CitationVerdict::Contradicted(_)),
        "{:?}",
        checks[0].verdict
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn in_range_citation_without_a_variable_claim_is_supported() {
    let dir = fixture_dir();
    let report = "The total is doubled at app/reports.py:3 before being returned.";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].verdict, CitationVerdict::Supported);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn citation_past_end_of_file_is_contradicted() {
    let dir = fixture_dir();
    let report = "The crash is at app/reports.py:99.";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    assert!(
        matches!(checks[0].verdict, CitationVerdict::Contradicted(_)),
        "{:?}",
        checks[0].verdict
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_file_is_unverifiable_not_contradicted() {
    let dir = fixture_dir();
    let report = "See app/missing.py:3 for the handler.";
    let checks = check_citations(report, &dir);
    assert_eq!(checks.len(), 1);
    assert!(
        matches!(checks[0].verdict, CitationVerdict::Unverifiable(_)),
        "{:?}",
        checks[0].verdict
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn non_citations_are_ignored() {
    let dir = fixture_dir();
    // Times, ratios, and URLs are not citations.
    let report = "Met at 12:30, ratio 3:4, mirror at https://example.dev/a.py:80.";
    assert!(check_citations(report, &dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
