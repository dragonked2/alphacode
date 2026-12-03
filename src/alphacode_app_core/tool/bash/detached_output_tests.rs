use super::*;

#[test]
fn detached_output_file_is_created_and_tightened_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let mode_of = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };

    // Fresh file: created 0600, not the umask default.
    let fresh = dir.path().join("fresh.out");
    let _file = open_detached_output(&fresh).expect("open fresh");
    assert_eq!(mode_of(&fresh), 0o600);

    // Pre-existing file with wide permissions: opening tightens it
    // (mode() alone only applies at creation).
    let existing = dir.path().join("existing.out");
    std::fs::write(&existing, "old").expect("seed file");
    std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644))
        .expect("widen permissions");
    assert_eq!(mode_of(&existing), 0o644);
    let _file = open_detached_output(&existing).expect("open existing");
    assert_eq!(mode_of(&existing), 0o600);
}
