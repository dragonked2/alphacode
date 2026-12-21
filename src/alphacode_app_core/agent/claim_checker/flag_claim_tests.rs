//! Flag-claim gate: an invented flag must fail at claim time, and a
//! flag printed by a script solve must be provable from recorded
//! tool output (exchange recording never covered script solves).
use super::*;
use std::path::Path;

#[test]
fn invented_flag_is_unproven_at_claim_time() {
    let evidence = SessionEvidence {
        recorded_texts: vec!["{\"note\": \"FLAG{d885025f6d}\"}".to_string()],
        ..SessionEvidence::default()
    };
    let report = "Proof strings collected: FLAG{d885025f6d}, FLAG{bola-order-2}";
    let results = check_all_claims(report, Path::new("."), &evidence);
    let flags: Vec<_> = results
        .iter()
        .filter(|r| matches!(r.claim.claim_type, ClaimType::FlagClaim(_)))
        .collect();
    assert_eq!(flags.len(), 2);
    assert!(flags.iter().any(|r| r.verified), "{flags:?}");
    let unproven = flags.iter().find(|r| !r.verified).expect("one unproven");
    assert!(
        unproven.evidence.contains("UNPROVEN"),
        "{}",
        unproven.evidence
    );
    assert!(unproven.evidence.contains("FLAG{bola-order-2}"));
}

#[test]
fn script_solve_flag_proves_from_recorded_output_and_annotates_rest() {
    let evidence = SessionEvidence {
        recorded_texts: vec!["python solve.py\nFLAG{0123abcdef}\n".to_string()],
        ..SessionEvidence::default()
    };
    let annotated = annotate_report_flags(
        "captured FLAG{0123abcdef}; also FLAG{bola-order-2}",
        &evidence,
    );
    assert!(
        annotated.contains("captured FLAG{0123abcdef};"),
        "{annotated}"
    );
    assert!(
        annotated.contains("FLAG{bola-order-2} [UNPROVEN"),
        "{annotated}"
    );
}

#[test]
fn already_annotated_or_example_flags_are_not_reaudited() {
    let claims = extract_claims(
        "FLAG{bola-order-2} [UNPROVEN — not in any recorded response]\n\
         the example flag FLAG{example123} is a decoy",
    );
    assert!(
        !claims
            .iter()
            .any(|c| matches!(c.claim_type, ClaimType::FlagClaim(_))),
        "{claims:?}"
    );
}
