use super::*;
#[test]
fn sampled_negative_results_do_not_certify_universal_absence() {
    for text in [
        "No RCE surface exists.",
        "RCE surface is absent.",
        "All access controls verified intact under the tested conditions.",
        "IDOR and BAC are refuted on this surface.",
    ] {
        let claims = extract_claims(text);
        assert!(
            claims
                .iter()
                .any(|c| c.claim_type == ClaimType::SecurityAbsence)
        );
        assert!(
            claims
                .iter()
                .all(|c| !check_claim(c, Path::new("."), &SessionEvidence::default()).verified)
        );
    }
    assert!(extract_claims("No vulnerability confirmed. No issue observed in the tested requests; cross-account coverage is blocked.").is_empty());
}
