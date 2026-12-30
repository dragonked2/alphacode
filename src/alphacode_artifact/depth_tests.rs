//! Depth tests for artifact metadata: enum serialization contracts (the
//! persisted wire names differ from the display labels), builder behaviour,
//! generated identifiers, and manifest defaults.

use super::metadata::{
    ArtifactManifest, ArtifactMetadata, ArtifactType, Classification, Confidentiality, ReportStatus,
};
use chrono::{TimeZone, Utc};
use std::collections::HashSet;

#[test]
fn artifact_type_wire_names_are_kebab_case() {
    let cases = [
        (ArtifactType::SecurityAssessment, "\"security-assessment\""),
        (ArtifactType::BugBountyReport, "\"bug-bounty-report\""),
        (ArtifactType::CtfWriteup, "\"ctf-writeup\""),
        (
            ArtifactType::Web3SecurityAssessment,
            "\"web3-security-assessment\"",
        ),
        (
            ArtifactType::ReconnaissanceReport,
            "\"reconnaissance-report\"",
        ),
        (
            ArtifactType::PenetrationTestReport,
            "\"penetration-test-report\"",
        ),
        (
            ArtifactType::SourceCodeSecurityReview,
            "\"source-code-security-review\"",
        ),
        (
            ArtifactType::ThreatIntelligenceReport,
            "\"threat-intelligence-report\"",
        ),
    ];
    for (kind, json) in cases {
        assert_eq!(serde_json::to_string(&kind).unwrap(), json);
        let back: ArtifactType = serde_json::from_str(json).unwrap();
        assert_eq!(back, kind);
        // as_str matches the wire name without quotes.
        assert_eq!(kind.as_str(), json.trim_matches('"'));
    }
    // Unknown wire names are rejected rather than mapped to a default.
    assert!(serde_json::from_str::<ArtifactType>("\"audit\"").is_err());
    assert_eq!(ArtifactType::default(), ArtifactType::SecurityAssessment);
}

#[test]
fn artifact_type_custom_variant_round_trips() {
    let custom = ArtifactType::Custom("red-team debrief".to_string());
    assert_eq!(custom.as_str(), "red-team debrief");
    assert_eq!(custom.display_name(), "red-team debrief");
    let json = serde_json::to_string(&custom).unwrap();
    assert_eq!(json, "{\"custom\":\"red-team debrief\"}");
    let back: ArtifactType = serde_json::from_str(&json).unwrap();
    assert_eq!(back, custom);
    // A custom type never equals a built-in with a similar name.
    assert_ne!(
        ArtifactType::Custom("security-assessment".to_string()),
        ArtifactType::SecurityAssessment
    );
}

#[test]
fn artifact_type_display_names_differ_from_wire_names() {
    assert_eq!(
        ArtifactType::SecurityAssessment.display_name(),
        "Security Assessment"
    );
    assert_eq!(ArtifactType::CtfWriteup.display_name(), "CTF Writeup");
    assert_eq!(
        ArtifactType::Web3SecurityAssessment.display_name(),
        "Web3 Security Assessment"
    );
    assert_eq!(
        ArtifactType::ThreatIntelligenceReport.display_name(),
        "Threat Intelligence Report"
    );
}

#[test]
fn artifact_types_dedup_in_hash_sets() {
    let mut set = HashSet::new();
    set.insert(ArtifactType::BugBountyReport);
    set.insert(ArtifactType::BugBountyReport);
    set.insert(ArtifactType::Custom("bug-bounty-report".to_string()));
    set.insert(ArtifactType::Custom("bug-bounty-report".to_string()));
    assert_eq!(set.len(), 2);
}

#[test]
fn classification_labels_vs_wire_names() {
    // Display labels are shouty; the persisted form is lowercase and
    // TopSecret loses its word boundary on the wire.
    let cases = [
        (Classification::Public, "PUBLIC", "\"public\""),
        (Classification::Internal, "INTERNAL", "\"internal\""),
        (
            Classification::Confidential,
            "CONFIDENTIAL",
            "\"confidential\"",
        ),
        (Classification::Restricted, "RESTRICTED", "\"restricted\""),
        (Classification::TopSecret, "TOP SECRET", "\"topsecret\""),
    ];
    for (level, label, json) in cases {
        assert_eq!(level.as_str(), label);
        assert_eq!(serde_json::to_string(&level).unwrap(), json);
        let back: Classification = serde_json::from_str(json).unwrap();
        assert_eq!(back, level);
    }
    assert_eq!(Classification::default(), Classification::Confidential);
    // The display label is not accepted back as a wire value.
    assert!(serde_json::from_str::<Classification>("\"TOP SECRET\"").is_err());
}

#[test]
fn confidentiality_and_status_wire_names() {
    for (level, json) in [
        (Confidentiality::Public, "\"public\""),
        (Confidentiality::Private, "\"private\""),
        (Confidentiality::Secret, "\"secret\""),
    ] {
        assert_eq!(level.as_str(), json.trim_matches('"'));
        assert_eq!(serde_json::to_string(&level).unwrap(), json);
        let back: Confidentiality = serde_json::from_str(json).unwrap();
        assert_eq!(back, level);
    }
    assert_eq!(Confidentiality::default(), Confidentiality::Private);

    for (status, json) in [
        (ReportStatus::Draft, "\"draft\""),
        (ReportStatus::InReview, "\"in_review\""),
        (ReportStatus::Final, "\"final\""),
        (ReportStatus::Published, "\"published\""),
        (ReportStatus::Archived, "\"archived\""),
    ] {
        assert_eq!(status.as_str(), json.trim_matches('"'));
        assert_eq!(serde_json::to_string(&status).unwrap(), json);
        let back: ReportStatus = serde_json::from_str(json).unwrap();
        assert_eq!(back, status);
    }
    assert_eq!(ReportStatus::default(), ReportStatus::Draft);
    assert!(serde_json::from_str::<ReportStatus>("\"in-review\"").is_err());
}

#[test]
fn metadata_new_applies_documented_defaults() {
    let meta = ArtifactMetadata::new("Quarterly review", ArtifactType::BugBountyReport);
    assert_eq!(meta.title, "Quarterly review");
    assert_eq!(meta.artifact_type, ArtifactType::BugBountyReport);
    assert_eq!(meta.subtitle, None);
    assert_eq!(meta.target, None);
    assert_eq!(meta.organization, None);
    assert_eq!(meta.author, None);
    assert_eq!(meta.start_date, None);
    assert_eq!(meta.end_date, None);
    assert_eq!(meta.version, "1.0.0");
    assert_eq!(meta.classification, Classification::Confidential);
    assert_eq!(meta.confidentiality, Confidentiality::Private);
    assert_eq!(meta.status, ReportStatus::Draft);
    assert!(meta.tags.is_empty());
    assert!(meta.custom_fields.is_empty());
    assert_eq!(meta.alphacode_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(meta.agent_version, None);
}

#[test]
fn metadata_report_id_has_year_and_four_digit_suffix() {
    let meta = ArtifactMetadata::new("T", ArtifactType::CtfWriteup);
    let parts: Vec<&str> = meta.report_id.split('-').collect();
    assert_eq!(parts.len(), 3, "{}", meta.report_id);
    assert_eq!(parts[0], "AC");
    assert_eq!(parts[1], meta.date.format("%Y").to_string());
    assert_eq!(parts[2].len(), 4, "{}", meta.report_id);
    assert!(
        parts[2].chars().all(|c| c.is_ascii_digit()),
        "{}",
        meta.report_id
    );
}

#[test]
fn metadata_builders_chain_and_overwrite() {
    let start = Utc.with_ymd_and_hms(2026, 6, 1, 9, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 6, 3, 17, 0, 0).unwrap();
    let meta = ArtifactMetadata::new("T", ArtifactType::PenetrationTestReport)
        .with_subtitle("external perimeter")
        .with_target("example.test", "web application")
        .with_organization("Example Org")
        .with_assessment_type("black box")
        .with_author("a. researcher")
        .with_assessor("team lead")
        .with_dates(start, end)
        .with_classification(Classification::Restricted)
        .with_confidentiality(Confidentiality::Secret)
        .with_status(ReportStatus::InReview)
        .with_version("2.1.0")
        .with_report_id("AC-2026-0042");
    assert_eq!(meta.subtitle.as_deref(), Some("external perimeter"));
    assert_eq!(meta.target.as_deref(), Some("example.test"));
    assert_eq!(meta.target_type.as_deref(), Some("web application"));
    assert_eq!(meta.organization.as_deref(), Some("Example Org"));
    assert_eq!(meta.assessment_type.as_deref(), Some("black box"));
    assert_eq!(meta.author.as_deref(), Some("a. researcher"));
    assert_eq!(meta.assessor.as_deref(), Some("team lead"));
    assert_eq!(meta.start_date, Some(start));
    assert_eq!(meta.end_date, Some(end));
    assert_eq!(meta.classification, Classification::Restricted);
    assert_eq!(meta.confidentiality, Confidentiality::Secret);
    assert_eq!(meta.status, ReportStatus::InReview);
    assert_eq!(meta.version, "2.1.0");
    assert_eq!(meta.report_id, "AC-2026-0042");

    // Re-applying a builder replaces the previous value.
    let meta = meta.with_status(ReportStatus::Final).with_version("2.1.1");
    assert_eq!(meta.status, ReportStatus::Final);
    assert_eq!(meta.version, "2.1.1");
    // Untouched fields survive chaining.
    assert_eq!(meta.title, "T");
}

#[test]
fn metadata_tags_append_and_custom_fields_overwrite() {
    let meta = ArtifactMetadata::new("T", ArtifactType::SecurityAssessment)
        .with_tag("web")
        .with_tag("api")
        .with_tag("web")
        .with_custom_field("scope", serde_json::json!(["a.test", "b.test"]))
        .with_custom_field("finding_count", serde_json::json!(3))
        .with_custom_field("finding_count", serde_json::json!(4));
    // Tags keep insertion order and duplicates.
    assert_eq!(meta.tags, ["web", "api", "web"]);
    assert_eq!(meta.custom_fields.len(), 2);
    assert_eq!(meta.custom_fields["finding_count"], serde_json::json!(4));
    assert_eq!(
        meta.custom_fields["scope"],
        serde_json::json!(["a.test", "b.test"])
    );
}

#[test]
fn metadata_serde_round_trip_preserves_everything() {
    let meta = ArtifactMetadata::new("Round trip", ArtifactType::Custom("debrief".into()))
        .with_target("host.test", "host")
        .with_classification(Classification::TopSecret)
        .with_status(ReportStatus::Published)
        .with_tag("x")
        .with_custom_field("nested", serde_json::json!({"a": [1, 2, {"b": null}]}));
    let json = serde_json::to_string(&meta).unwrap();
    assert!(json.contains("\"classification\":\"topsecret\""), "{json}");
    assert!(json.contains("\"status\":\"published\""), "{json}");
    let back: ArtifactMetadata = serde_json::from_str(&json).unwrap();
    assert_eq!(back.title, "Round trip");
    assert_eq!(back.artifact_type, ArtifactType::Custom("debrief".into()));
    assert_eq!(back.classification, Classification::TopSecret);
    assert_eq!(back.status, ReportStatus::Published);
    assert_eq!(back.tags, ["x"]);
    assert_eq!(back.custom_fields, meta.custom_fields);
    assert_eq!(back.date, meta.date);
    assert_eq!(back.report_id, meta.report_id);
}

#[test]
fn metadata_deserialization_requires_core_fields() {
    // No serde defaults: a document missing fields is an error, and
    // unknown extra fields are ignored for forward compatibility.
    assert!(serde_json::from_str::<ArtifactMetadata>("{}").is_err());
    let meta = ArtifactMetadata::new("T", ArtifactType::SecurityAssessment);
    let mut value = serde_json::to_value(&meta).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("future_field".to_string(), serde_json::json!(true));
    let back: ArtifactMetadata = serde_json::from_value(value).unwrap();
    assert_eq!(back.title, "T");

    let mut value = serde_json::to_value(&meta).unwrap();
    value.as_object_mut().unwrap().remove("title");
    assert!(serde_json::from_value::<ArtifactMetadata>(value).is_err());
}

#[test]
fn manifest_new_generates_uuid_and_version_defaults() {
    let manifest = ArtifactManifest::new(ArtifactType::ReconnaissanceReport, "abc123".to_string());
    assert_eq!(manifest.artifact_type, ArtifactType::ReconnaissanceReport);
    assert_eq!(manifest.source_hash, "abc123");
    assert_eq!(manifest.template_version, "1.0.0");
    assert_eq!(manifest.schema_version, "1.0.0");
    assert_eq!(manifest.generator_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest.alphacode_version, env!("CARGO_PKG_VERSION"));
    assert!(manifest.input_files.is_empty());
    assert!(manifest.dependencies.is_empty());
    // UUID v4 textual form: 8-4-4-4-12 hex with version nibble 4.
    let id = &manifest.artifact_id;
    assert_eq!(id.len(), 36, "{id}");
    let groups: Vec<&str> = id.split('-').collect();
    assert_eq!(
        groups.iter().map(|g| g.len()).collect::<Vec<_>>(),
        [8, 4, 4, 4, 12]
    );
    assert!(groups[2].starts_with('4'), "version nibble: {id}");
    assert!(
        id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'),
        "{id}"
    );
}

#[test]
fn manifest_ids_are_unique_and_round_trip() {
    let a = ArtifactManifest::new(ArtifactType::CtfWriteup, "h1".to_string());
    let b = ArtifactManifest::new(ArtifactType::CtfWriteup, "h1".to_string());
    assert_ne!(a.artifact_id, b.artifact_id);

    let mut manifest = a;
    manifest.input_files.push("notes.md".to_string());
    manifest
        .dependencies
        .insert("template".to_string(), "1.0.0".to_string());
    let json = serde_json::to_string(&manifest).unwrap();
    let back: ArtifactManifest = serde_json::from_str(&json).unwrap();
    assert_eq!(back.artifact_id, manifest.artifact_id);
    assert_eq!(back.input_files, ["notes.md"]);
    assert_eq!(back.dependencies["template"], "1.0.0");
    assert_eq!(back.created_at, manifest.created_at);
}
