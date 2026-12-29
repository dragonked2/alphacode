//! Depth tests for storage primitives: env-file upserts, backup naming,
//! JSON recovery paths, append-only journal lines, and path resolution
//! guards. Everything runs in unique temp dirs; no process env is mutated.

use super::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[test]
fn resolve_home_trims_and_absolutizes() {
    assert_eq!(resolve_alphacode_home(None), None);
    assert_eq!(resolve_alphacode_home(Some("")), None);
    assert_eq!(resolve_alphacode_home(Some(" \t ")), None);
    // Surrounding whitespace is not part of the path.
    let trimmed = resolve_alphacode_home(Some("  /tmp/some-home  ")).unwrap();
    #[cfg(unix)]
    assert_eq!(trimmed, PathBuf::from("/tmp/some-home"));
    #[cfg(not(unix))]
    {
        assert!(trimmed.is_absolute(), "{trimmed:?}");
        assert!(trimmed.ends_with("some-home"), "{trimmed:?}");
    }
    let relative = resolve_alphacode_home(Some("nested/relative-home")).unwrap();
    assert!(relative.is_absolute(), "{relative:?}");
    assert!(relative.ends_with("nested/relative-home"), "{relative:?}");
}

#[test]
fn user_home_path_rejects_absolute_relative_argument() {
    let absolute = std::env::temp_dir().join("elsewhere");
    let err = user_home_path(&absolute).expect_err("absolute path rejected");
    assert!(err.to_string().contains("expects a relative path"), "{err}");
    // A relative path resolves somewhere ending with the requested suffix,
    // whether or not ALPHACODE_HOME is set by a parallel test.
    let resolved = user_home_path("some/tool/config.json").unwrap();
    assert!(resolved.ends_with("some/tool/config.json"), "{resolved:?}");
}

#[test]
fn backup_path_appends_to_full_file_name() {
    assert_eq!(
        backup_path(Path::new("/x/auth.json")),
        PathBuf::from("/x/auth.json.bak")
    );
    assert_eq!(
        backup_path(Path::new("/x/auth")),
        PathBuf::from("/x/auth.bak")
    );
    assert_eq!(
        backup_path(Path::new("/x/.env")),
        PathBuf::from("/x/.env.bak")
    );
    assert_eq!(
        backup_path(Path::new("/x/archive.tar.gz")),
        PathBuf::from("/x/archive.tar.gz.bak")
    );
    // Legacy stem form differs exactly where extensions could collide.
    assert_eq!(
        legacy_backup_path(Path::new("/x/auth.json")),
        PathBuf::from("/x/auth.bak")
    );
    assert_eq!(
        legacy_backup_path(Path::new("/x/auth")),
        PathBuf::from("/x/auth.bak")
    );
}

#[test]
fn env_upsert_collapses_duplicates_and_preserves_other_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("provider.env");
    std::fs::write(
        &path,
        "# comment\nKEY=old-one\nOTHER=keep\nKEY=old-two\n\n# trailing\n",
    )
    .unwrap();
    upsert_env_file_value(&path, "KEY", Some("new")).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    assert_eq!(content.matches("KEY=").count(), 1, "{content}");
    assert!(content.contains("KEY=new\n"), "{content}");
    assert!(content.contains("# comment\n"), "{content}");
    assert!(content.contains("OTHER=keep\n"), "{content}");
    assert!(content.contains("# trailing\n"), "{content}");
    assert!(!content.contains("old-one"), "{content}");
}

#[test]
fn env_upsert_appends_new_key_and_handles_missing_trailing_newline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("provider.env");
    std::fs::write(&path, "OTHER=keep").unwrap();
    upsert_env_file_value(&path, "NEW_KEY", Some("v=with=equals")).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "OTHER=keep\nNEW_KEY=v=with=equals\n"
    );
    // Empty value is a real assignment, distinct from removal.
    upsert_env_file_value(&path, "NEW_KEY", Some("")).unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("NEW_KEY=\n")
    );
}

#[test]
fn env_upsert_creates_parent_directories() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/deeper/provider.env");
    upsert_env_file_value(&path, "KEY", Some("value")).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "KEY=value\n");
}

#[test]
fn env_upsert_key_validation_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("provider.env");
    for bad in ["", "1KEY", "KEY-NAME", "KEY NAME", "KEY.NAME", "kéy"] {
        assert!(
            upsert_env_file_value(&path, bad, Some("x")).is_err(),
            "{bad:?} must be rejected"
        );
    }
    for good in ["_KEY", "K", "KEY_1", "a1_B2"] {
        assert!(
            upsert_env_file_value(&path, good, Some("x")).is_ok(),
            "{good:?} must be accepted"
        );
    }
    // Carriage returns in values are rejected just like newlines.
    assert!(upsert_env_file_value(&path, "KEY", Some("x\rINJECTED=y")).is_err());
}

#[test]
fn env_removal_of_absent_key_and_last_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("provider.env");
    upsert_env_file_value(&path, "ONLY", Some("v")).unwrap();
    // Removing a key that is not present leaves content intact.
    upsert_env_file_value(&path, "ABSENT", None).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "ONLY=v\n");
    // Removing the last key leaves an empty (but existing) file.
    upsert_env_file_value(&path, "ONLY", None).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    assert!(!backup_path(&path).exists());
}

#[test]
fn env_upsert_does_not_match_key_prefixes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("provider.env");
    std::fs::write(&path, "KEY_EXTRA=keep\nKEY=old\n").unwrap();
    upsert_env_file_value(&path, "KEY", Some("new")).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(content.contains("KEY_EXTRA=keep\n"), "{content}");
    assert!(content.contains("KEY=new\n"), "{content}");
}

#[test]
fn write_and_read_json_round_trip_nested_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/state.json");
    let value = serde_json::json!({
        "name": "session",
        "counts": [1, 2, 3],
        "nested": {"flag": true, "nothing": null},
        "unicode": "héllo 界"
    });
    write_json(&path, &value).unwrap();
    let back: serde_json::Value = read_json(&path).unwrap();
    assert_eq!(back, value);

    // Typed round trip through the fast writer too.
    let typed: BTreeMap<String, Vec<u32>> =
        BTreeMap::from([("a".to_string(), vec![1, 2]), ("b".to_string(), vec![])]);
    write_json_fast(&path, &typed).unwrap();
    let back: BTreeMap<String, Vec<u32>> = read_json(&path).unwrap();
    assert_eq!(back, typed);
}

#[test]
fn write_bytes_and_text_secret_round_trip_binary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blob.bin");
    let bytes: Vec<u8> = (0u8..=255).collect();
    write_bytes(&path, &bytes).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    // Rewriting keeps the previous content as the backup.
    write_bytes(&path, b"second").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    assert_eq!(std::fs::read(backup_path(&path)).unwrap(), bytes);

    let text_path = dir.path().join("secret.txt");
    write_text_secret(&text_path, "token-value").unwrap();
    assert_eq!(std::fs::read_to_string(&text_path).unwrap(), "token-value");
}

#[test]
fn failed_serialization_preserves_existing_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    write_json(&path, &"original").unwrap();
    // Tuple map keys cannot serialize as JSON object keys.
    let invalid = BTreeMap::from([((1, 2), "invalid")]);
    assert!(write_json(&path, &invalid).is_err());
    assert_eq!(read_json::<String>(&path).unwrap(), "original");
    // No temp staging files are left behind.
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["state.json"], "{names:?}");
}

#[test]
fn read_json_missing_and_corrupt_without_backup_errors() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    assert!(read_json::<serde_json::Value>(&missing).is_err());

    let corrupt = dir.path().join("corrupt.json");
    std::fs::write(&corrupt, "{not json").unwrap();
    let err = read_json::<serde_json::Value>(&corrupt).unwrap_err();
    assert!(err.to_string().contains("Corrupt JSON"), "{err}");
    // The corrupt file is left as found when there is nothing to restore.
    assert_eq!(std::fs::read_to_string(&corrupt).unwrap(), "{not json");
}

#[test]
fn read_json_corrupt_primary_and_backup_reports_both() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, "{primary").unwrap();
    std::fs::write(backup_path(&path), "{backup").unwrap();
    let err = read_json::<serde_json::Value>(&path).unwrap_err();
    assert!(err.to_string().contains("backup also corrupt"), "{err}");
}

#[test]
fn read_json_recovers_from_legacy_backup_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, "{corrupt").unwrap();
    // Only the legacy stem backup exists (pre-rename layout).
    std::fs::write(legacy_backup_path(&path), "\"legacy-good\"").unwrap();
    let recovered: String = read_json(&path).unwrap();
    assert_eq!(recovered, "legacy-good");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"legacy-good\"");
}

#[test]
fn read_json_prefers_new_backup_over_legacy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, "{corrupt").unwrap();
    std::fs::write(backup_path(&path), "\"new-good\"").unwrap();
    std::fs::write(legacy_backup_path(&path), "\"legacy-good\"").unwrap();
    let recovered: String = read_json(&path).unwrap();
    assert_eq!(recovered, "new-good");
}

#[test]
fn recovery_handler_observes_event_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, "{corrupt").unwrap();
    std::fs::write(backup_path(&path), "42").unwrap();
    let mut events = Vec::new();
    let value: u32 = read_json_with_recovery_handler(&path, |event| {
        events.push(match event {
            StorageRecoveryEvent::CorruptPrimary { .. } => "corrupt",
            StorageRecoveryEvent::RecoveredFromBackup { .. } => "recovered",
            StorageRecoveryEvent::QuarantinedCorruptPrimary { .. } => "quarantined",
            StorageRecoveryEvent::RestoreFailed { .. } => "restore-failed",
        });
    })
    .unwrap();
    assert_eq!(value, 42);
    assert_eq!(events, ["corrupt", "recovered", "quarantined"]);
}

#[test]
fn recovery_handler_not_called_for_healthy_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    write_json(&path, &7u32).unwrap();
    let mut called = false;
    let value: u32 = read_json_with_recovery_handler(&path, |_| called = true).unwrap();
    assert_eq!(value, 7);
    assert!(!called);
}

#[test]
fn append_json_lines_accumulate_and_report_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal/events.jsonl");
    // The dir-creating variant makes parent directories.
    append_json_line_fast(&path, &serde_json::json!({"n": 1})).unwrap();
    let written = append_json_line_fast_no_dir(&path, &serde_json::json!({"n": 2})).unwrap();
    assert_eq!(written, "{\"n\":2}\n".len() as u64);
    append_json_line_fast_no_dir(&path, &"plain").unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    assert_eq!(content, "{\"n\":1}\n{\"n\":2}\n\"plain\"\n");
    // Every line is independently parseable JSON.
    for line in content.lines() {
        let _: serde_json::Value = serde_json::from_str(line).unwrap();
    }
}

#[test]
fn append_no_dir_fails_when_parent_missing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing/events.jsonl");
    assert!(append_json_line_fast_no_dir(&path, &1).is_err());
    assert!(!path.exists());
}

#[test]
fn ensure_dir_creates_nested_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a/b/c");
    ensure_dir(&nested).unwrap();
    assert!(nested.is_dir());
    ensure_dir(&nested).unwrap();
    assert!(nested.is_dir());
}

#[test]
fn validate_external_auth_file_accepts_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    std::fs::write(&path, "{}").unwrap();
    let resolved = validate_external_auth_file(&path).unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&path).unwrap());
}

#[test]
fn validate_external_auth_file_rejects_missing_and_directories() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope.json");
    let err = validate_external_auth_file(&missing).unwrap_err();
    assert!(err.to_string().contains("Failed to inspect"), "{err}");

    let err = validate_external_auth_file(dir.path()).unwrap_err();
    assert!(err.to_string().contains("not a regular file"), "{err}");
}

#[cfg(unix)]
#[test]
fn validate_external_auth_file_rejects_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.json");
    std::fs::write(&target, "{}").unwrap();
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let err = validate_external_auth_file(&link).unwrap_err();
    assert!(err.to_string().contains("via symlink"), "{err}");
}

#[test]
fn session_schema_version_edge_values() {
    // Version 0 (explicit) and the current version load.
    assert!(check_session_schema_version(&serde_json::json!({"schema_version": 0})).is_ok());
    assert!(
        check_session_schema_version(
            &serde_json::json!({"schema_version": SESSION_SCHEMA_VERSION})
        )
        .is_ok()
    );
    // Non-integer shapes are corrupt, not guessed at.
    for bad in [
        serde_json::json!({"schema_version": 1.0}),
        serde_json::json!({"schema_version": null}),
        serde_json::json!({"schema_version": true}),
        serde_json::json!({"schema_version": [1]}),
    ] {
        assert!(check_session_schema_version(&bad).is_err(), "{bad}");
    }
    // A non-object document has no version field and passes the check;
    // shape validation is the deserializer's job.
    assert!(check_session_schema_version(&serde_json::json!([1, 2])).is_ok());
    let err = check_session_schema_version(&serde_json::json!({"schema_version": 99})).unwrap_err();
    assert!(err.to_string().contains("newer than supported"), "{err}");
}

#[test]
fn prune_and_remove_are_idempotent_for_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    prune_backup(&path).unwrap();
    remove_file_and_backup(&path).unwrap();

    std::fs::write(&path, "{}").unwrap();
    std::fs::write(backup_path(&path), "{}").unwrap();
    std::fs::write(legacy_backup_path(&path), "{}").unwrap();
    prune_backup(&path).unwrap();
    assert!(path.exists(), "prune only removes backups");
    assert!(!backup_path(&path).exists());
    assert!(!legacy_backup_path(&path).exists());
}

#[test]
fn harden_secret_file_permissions_tolerates_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    // Best-effort hardening must not panic or create the file.
    harden_secret_file_permissions(&dir.path().join("missing.env"));
    assert!(!dir.path().join("missing.env").exists());
    let present = dir.path().join("present.env");
    std::fs::write(&present, "KEY=v\n").unwrap();
    harden_secret_file_permissions(&present);
    assert_eq!(std::fs::read_to_string(&present).unwrap(), "KEY=v\n");
}
