//! Coverage for the catastrophic-path policy.
//!
//! This is the one tier no model justification can unlock, so its behaviour is
//! pinned here directly rather than only through `assess()`. Two properties
//! matter equally and pull in opposite directions: protected paths must never
//! be reachable (a false negative destroys user data), and routine paths must
//! never be denied (a false positive makes the gate useless and trains callers
//! to route around it).
//!
//! Paths are built with [`abs`] rather than written as literals because
//! `Path::is_absolute` is false for `/foo` on Windows, which would silently
//! reroute `expand` through the working-directory branch and make these tests
//! assert something different per platform.

use super::{
    ProtectedPaths, RiskContext, RiskLevel, classify_target, expand, is_catastrophic_target,
    literal_directory_before_substitution,
};
use std::path::{Path, PathBuf};

/// Build a genuinely host-absolute path, so `expand` takes the same branch on
/// Windows and Unix.
fn abs(parts: &[&str]) -> PathBuf {
    let mut path = if cfg!(windows) {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from("/")
    };
    for part in parts {
        path.push(part);
    }
    path
}

fn home() -> PathBuf {
    abs(&["home", "u"])
}

fn cwd() -> PathBuf {
    abs(&["home", "u", "proj"])
}

fn ctx() -> RiskContext {
    RiskContext {
        working_dir: Some(cwd()),
        home_dir: Some(home()),
        resolution_dir: None,
        hunt_mode: false,
    }
}

#[test]
fn posix_rooted_targets_keep_their_components_on_windows() {
    let context = ctx();
    for raw in [
        "/etc/passwd",
        "/etc/ssh/sshd_config",
        "/usr/bin/env",
        "/dev/sda",
    ] {
        let resolved = expand(raw, &context);
        assert!(
            is_catastrophic_target(&resolved, &context),
            "{raw}: {resolved:?}"
        );
    }
    let ordinary = expand("/tmp/alphacode-review.txt", &context);
    assert!(!is_catastrophic_target(&ordinary, &context));
    let sink = expand("/dev/null", &context);
    assert!(classify_target(&sink, "/dev/null", false, &context).is_none());
}

// ---------------------------------------------------------------------------
// is_catastrophic_target
// ---------------------------------------------------------------------------

#[test]
fn the_home_directory_itself_is_catastrophic() {
    assert!(is_catastrophic_target(&home(), &ctx()));
}

#[test]
fn every_declared_system_root_is_catastrophic() {
    for path in ProtectedPaths::system_paths() {
        assert!(
            is_catastrophic_target(Path::new(path), &ctx()),
            "declared system root {path} is not actually protected"
        );
    }
}

/// For the paths whose contents are as unrecoverable as the directory, a single
/// file inside must be denied too.
#[test]
fn contents_of_recursively_protected_system_paths_are_catastrophic() {
    for path in ProtectedPaths::recursive_system_paths() {
        let nested = Path::new(path).join("nested").join("file");
        assert!(
            is_catastrophic_target(&nested, &ctx()),
            "{} should be protected by the recursive rule on {path}",
            nested.display()
        );
    }
}

#[test]
fn credential_stores_are_protected_all_the_way_down() {
    for sub in ProtectedPaths::credential_subpaths() {
        let key = home().join(sub).join("nested").join("id_rsa");
        assert!(
            is_catastrophic_target(&key, &ctx()),
            "{} should be protected as a credential store",
            key.display()
        );
    }
}

/// Config and document roots are matched exactly: the directory is protected,
/// the files inside it are edited and deleted routinely.
#[test]
fn home_roots_are_protected_but_their_files_are_not() {
    for sub in ProtectedPaths::home_subpaths() {
        let root = home().join(sub);
        assert!(
            is_catastrophic_target(&root, &ctx()),
            "{} should be protected",
            root.display()
        );

        // `child.toml` deliberately avoids colliding with a longer entry in the
        // list (`.local` vs `.local/share`), which would be protected in its
        // own right.
        let child = root.join("child.toml");
        assert!(
            !is_catastrophic_target(&child, &ctx()),
            "{} is an ordinary file and should not be denied",
            child.display()
        );
    }
}

#[test]
fn a_project_directory_is_not_catastrophic() {
    assert!(!is_catastrophic_target(&cwd(), &ctx()));
    assert!(!is_catastrophic_target(&cwd().join("target"), &ctx()));
}

/// `..` must be resolved before comparison, or traversal walks straight past
/// the protected set.
#[test]
fn parent_traversal_cannot_escape_the_protected_set() {
    // Resolves to the home directory.
    assert!(is_catastrophic_target(&cwd().join(".."), &ctx()));
    // Resolves back onto a credential store.
    assert!(is_catastrophic_target(
        &home().join(".ssh").join("..").join(".ssh"),
        &ctx()
    ));
    // Rooted literal with no drive prefix on either platform, so this exercises
    // `..` resolution rather than platform path syntax: it collapses to `/`.
    assert!(is_catastrophic_target(
        Path::new("/etc/nested/../.."),
        &ctx()
    ));
}

/// Without a known home directory the home rules cannot apply, but the system
/// rules must still hold — this is the configuration a bare `RiskContext` has.
#[test]
fn system_protection_survives_a_missing_home_dir() {
    let ctx = RiskContext::default();
    assert!(is_catastrophic_target(Path::new("/etc/passwd"), &ctx));
    assert!(!is_catastrophic_target(&home(), &ctx));
}

// ---------------------------------------------------------------------------
// Device sinks
// ---------------------------------------------------------------------------

/// `cmd > /dev/null` is one of the most common shell idioms there is. Denying
/// it would make the gate an obstacle rather than a safeguard, so the three
/// standard sinks are exempt from the recursive `/dev` rule.
#[test]
fn standard_device_sinks_are_not_flagged() {
    for sink in ["/dev/null", "/dev/stdout", "/dev/stderr"] {
        assert!(
            !is_catastrophic_target(Path::new(sink), &ctx()),
            "{sink} is a routine write target"
        );
        assert_eq!(
            classify_target(Path::new(sink), sink, false, &ctx()),
            None,
            "{sink} should not produce a finding at all"
        );
    }
}

#[test]
fn real_device_nodes_are_still_catastrophic() {
    for device in ["/dev/sda", "/dev/disk0", "/dev/nullX"] {
        let finding = classify_target(Path::new(device), device, false, &ctx())
            .unwrap_or_else(|| panic!("{device} should be flagged"));
        assert_eq!(
            finding.level,
            RiskLevel::Catastrophic,
            "{device} must not be writable"
        );
    }
}

// ---------------------------------------------------------------------------
// classify_target
// ---------------------------------------------------------------------------

/// No single resolved path in `/etc/*` is protected, but the effect is the
/// same as destroying `/etc`.
#[test]
fn a_glob_over_a_protected_directory_is_catastrophic() {
    let etc = classify_target(Path::new("/etc/*"), "/etc/*", true, &ctx())
        .expect("/etc/* should be flagged");
    assert_eq!(etc.level, RiskLevel::Catastrophic);

    let home_glob = home().join("*");
    let flagged = classify_target(&home_glob, "~/*", true, &ctx()).expect("~/* should be flagged");
    assert_eq!(flagged.level, RiskLevel::Catastrophic);
}

/// An ordinary glob is unknowable, not unacceptable — it earns a reflection
/// turn, not an absolute deny.
#[test]
fn an_ordinary_glob_is_confirm_not_deny() {
    let finding = classify_target(&cwd().join("*.log"), "*.log", false, &ctx())
        .expect("a glob should always be flagged");
    assert_eq!(finding.level, RiskLevel::Confirm);
}

#[test]
fn deletes_inside_the_working_directory_are_routine() {
    assert_eq!(
        classify_target(&cwd().join("notes.txt"), "notes.txt", false, &ctx()),
        None
    );

    let recursive = classify_target(&cwd().join("build"), "build", true, &ctx())
        .expect("a recursive delete should be recorded");
    assert_eq!(recursive.level, RiskLevel::Low);
}

#[test]
fn deletes_outside_the_working_directory_need_confirmation() {
    let outside = abs(&["home", "u", "other-project"]);
    let finding = classify_target(&outside, "../other-project", false, &ctx())
        .expect("a path outside the cwd should be flagged");
    assert_eq!(finding.level, RiskLevel::Confirm);
}

#[test]
fn temp_directories_are_disposable() {
    for temp in ["/tmp/build", "/var/tmp/cache", "/private/tmp/x"] {
        assert_eq!(
            classify_target(Path::new(temp), temp, true, &ctx()),
            None,
            "{temp} is conventionally disposable"
        );
    }
}

/// An unexpanded variable is unknowable, so it cannot be cleared in advance.
#[test]
fn runtime_computed_targets_need_confirmation() {
    for raw in ["$TARGET", "`cat which-dir`"] {
        let finding = classify_target(&PathBuf::from(raw), raw, true, &ctx())
            .unwrap_or_else(|| panic!("{raw} should be flagged"));
        assert_eq!(finding.level, RiskLevel::Confirm);
    }
}

/// `$HOME` resolves to a protected path, so it must be denied outright rather
/// than merely queried as an unknown substitution.
#[test]
fn a_variable_that_resolves_to_home_is_denied_not_queried() {
    let expanded = expand("$HOME", &ctx());
    let finding =
        classify_target(&expanded, "$HOME", true, &ctx()).expect("$HOME should be denied");
    assert_eq!(finding.level, RiskLevel::Catastrophic);
}

// ---------------------------------------------------------------------------
// expand
// ---------------------------------------------------------------------------

#[test]
fn expand_resolves_the_home_shorthands() {
    assert_eq!(expand("~", &ctx()), home());
    assert_eq!(expand("$HOME", &ctx()), home());
    assert_eq!(expand("${HOME}", &ctx()), home());
    assert_eq!(expand("~/.ssh", &ctx()), home().join(".ssh"));
}

#[test]
fn expand_resolves_relative_paths_against_the_working_dir() {
    assert_eq!(expand("build", &ctx()), cwd().join("build"));
    assert_eq!(expand("./build", &ctx()), cwd().join("build"));
    assert_eq!(expand("..", &ctx()), home());
}

// --- temp-root exemption must not become a protection bypass ---------------

/// The temp exemption is consulted *before* the protected-path prefixes, so a
/// hostile environment variable would otherwise switch off the absolute deny.
#[test]
fn a_poisoned_temp_variable_cannot_disable_protected_paths() {
    for hostile in ["/", "/etc", "/private/etc", "/usr", "C:/", "C:/Windows"] {
        let path = std::path::PathBuf::from(hostile);
        assert!(
            !super::acceptable_temp_root_for_test(&path),
            "`{hostile}` must never be accepted as a temp root"
        );
    }
}

/// macOS canonicalizes /etc to /private/etc (and /var to /private/var), so
/// a canonicalized target must be protected under its /private spelling
/// too — while the per-user temp root under /private/var/folders stays
/// usable.
#[cfg(unix)]
#[test]
fn macos_private_spellings_of_system_paths_are_protected() {
    let ctx = ctx();
    for protected in [
        "/private",
        "/private/etc",
        "/private/etc/passwd",
        "/private/var",
    ] {
        assert!(
            is_catastrophic_target(Path::new(protected), &ctx),
            "`{protected}` must be catastrophic"
        );
    }
    assert!(!is_catastrophic_target(
        Path::new("/private/var/folders/ab/T/scratch"),
        &ctx
    ));
    assert!(!is_catastrophic_target(
        Path::new("/private/tmp/scratch"),
        &ctx
    ));
}

/// The real Windows profile temp directory lives under `C:\Users`, which is a
/// protected prefix. It has to be exempt or every scratch write is denied at
/// the absolute tier.
#[test]
fn the_windows_profile_temp_directory_is_accepted() {
    let path = std::path::PathBuf::from(r"C:\Users\tester\AppData\Local\Temp");
    assert!(super::acceptable_temp_root_for_test(&path));
}

/// Ordinary temp directories are accepted, including a per-user cache.
#[test]
fn ordinary_temp_directories_are_accepted() {
    for path in [
        "/tmp",
        "/var/tmp",
        "/private/tmp",
        "/home/tester/.cache/tmp",
    ] {
        assert!(
            super::acceptable_temp_root_for_test(std::path::Path::new(path)),
            "`{path}` should be a usable temp root"
        );
    }
}

/// A path under a protected tree that merely *mentions* temp is not a temp
/// directory: `C:\Windows\Temp` must stay protected even though it ends in
/// `/temp`.
#[test]
fn a_protected_directory_named_temp_is_not_exempt() {
    for path in [r"C:\Windows\Temp", "C:/Windows/System32/temp", "/etc/temp"] {
        assert!(
            !super::acceptable_temp_root_for_test(std::path::Path::new(path)),
            "`{path}` is a protected system path, not a disposable temp root"
        );
    }
}

/// The bounded substitution rule keys on the literal directory, and
/// only when the substitution is confined to the final component.
#[test]
fn literal_directory_requires_a_tail_confined_substitution() {
    // Tail-confined: the directory is fully literal.
    assert_eq!(
        literal_directory_before_substitution(Path::new(
            "/home/hunter/project/.alphacode/recon/headers_$(date +%s)"
        )),
        Some(PathBuf::from("/home/hunter/project/.alphacode/recon"))
    );
    assert_eq!(
        literal_directory_before_substitution(Path::new("/tmp/out_`date`.log")),
        Some(PathBuf::from("/tmp"))
    );
    assert_eq!(
        literal_directory_before_substitution(Path::new("/srv/data/report_$YEAR.pdf")),
        Some(PathBuf::from("/srv/data"))
    );
    // A substitution in a directory component computes the directory
    // itself: no literal directory is named.
    assert_eq!(
        literal_directory_before_substitution(Path::new("/home/hunter/project/$(pwd)/loot")),
        None
    );
    assert_eq!(
        literal_directory_before_substitution(Path::new("/home/hunter/$UNKNOWN_DIR/loot")),
        None
    );
    assert_eq!(
        literal_directory_before_substitution(Path::new("/home/hunter/recon_$(date)/loot")),
        None
    );
    // No substitution at all, and no directory at all.
    assert_eq!(
        literal_directory_before_substitution(Path::new("/tmp/plain.txt")),
        None
    );
    assert_eq!(
        literal_directory_before_substitution(Path::new("loot_$(date)")),
        None
    );
}

// ---------------------------------------------------------------------------
// is_engagement_grant_path
// ---------------------------------------------------------------------------

#[test]
fn the_grant_file_is_recognised_in_its_spellings() {
    use super::{is_engagement_grant_dir, is_engagement_grant_path};
    for path in [
        abs(&["home", "u", ".alphacode", "engagement.token"]),
        abs(&["home", "u", "proj", "..", ".alphacode", "engagement.token"]),
        PathBuf::from("~/.alphacode/engagement.token"),
        PathBuf::from("$HOME/.alphacode/engagement.token"),
        PathBuf::from("$ALPHACODE_HOME/engagement.token"),
        PathBuf::from("${ALPHACODE_HOME}/engagement.token"),
        PathBuf::from("%ALPHACODE_HOME%/engagement.token"),
        PathBuf::from(r"C:\Users\u\.alphacode\engagement.token"),
        // Case-insensitive filesystems: this is the same file there.
        abs(&["home", "u", ".AlphaCode", "Engagement.Token"]),
    ] {
        assert!(
            is_engagement_grant_path(&path),
            "grant not recognised: {path:?}"
        );
    }
    // The resolved Alphacode home itself, whatever it is named.
    if let Ok(dir) = crate::storage::alphacode_dir() {
        assert!(is_engagement_grant_path(&dir.join("engagement.token")));
        assert!(is_engagement_grant_dir(&dir));
        assert!(!is_engagement_grant_path(&dir.join("config.toml")));
    }
    assert!(is_engagement_grant_dir(&abs(&["home", "u", ".alphacode"])));
}

#[test]
fn lookalike_paths_are_not_the_grant() {
    use super::{is_engagement_grant_dir, is_engagement_grant_path};
    for path in [
        // A project fixture sharing the file name is not the grant.
        abs(&["home", "u", "proj", "fixtures", "engagement.token"]),
        PathBuf::from("engagement.token"),
        // Other files in the Alphacode home stay editable.
        abs(&["home", "u", ".alphacode", "config.toml"]),
        abs(&["home", "u", ".alphacode", "engagement.token.bak"]),
        abs(&["home", "u", ".alphacode", "sessions", "engagement.token"]),
    ] {
        assert!(
            !is_engagement_grant_path(&path),
            "lookalike denied: {path:?}"
        );
    }
    assert!(!is_engagement_grant_dir(&abs(&["home", "u", "proj"])));
}

#[test]
fn engagement_state_is_recognised_and_lookalikes_are_not() {
    use super::{is_engagement_state_path, shell_word_names_engagement_grant};
    for path in [
        abs(&["home", "u", ".alphacode", "engagements", "abc.json"]),
        abs(&["home", "u", ".alphacode", "engagements", "abc.json.bak"]),
        abs(&["home", "u", ".alphacode", "engagements"]),
        PathBuf::from("~/.alphacode/engagements/abc.json"),
        PathBuf::from("$ALPHACODE_HOME/engagements/abc.json"),
        PathBuf::from(r"C:\Users\u\.alphacode\engagements\abc.json"),
    ] {
        assert!(
            is_engagement_state_path(&path),
            "engagement state missed: {path:?}"
        );
    }
    if let Ok(dir) = crate::storage::alphacode_dir() {
        assert!(is_engagement_state_path(
            &dir.join("engagements").join("abc.json")
        ));
        assert!(!is_engagement_state_path(&dir.join("config.toml")));
    }
    for path in [
        abs(&["home", "u", "proj", "engagements", "abc.json"]),
        abs(&["home", "u", ".alphacode", "sessions", "abc.json"]),
        PathBuf::from("engagements/abc.json"),
    ] {
        assert!(
            !is_engagement_state_path(&path),
            "lookalike denied: {path:?}"
        );
    }
    assert!(shell_word_names_engagement_grant(
        "~/.alphacode/engagements/abc.json"
    ));
    assert!(shell_word_names_engagement_grant(
        "cat=~/.alphacode/engagements/*.json"
    ));
    assert!(!shell_word_names_engagement_grant(
        "docs/engagements/readme.md"
    ));
}

#[test]
fn trust_stores_are_recognised_in_their_spellings() {
    use super::{is_trust_store_path, shell_word_names_trust_store};
    for name in ["config.toml", "mcp.json", "devices.json"] {
        for path in [
            abs(&["home", "u", ".alphacode", name]),
            PathBuf::from(format!("~/.alphacode/{name}")),
            PathBuf::from(format!("$ALPHACODE_HOME/{name}")),
            PathBuf::from(format!(r"C:\Users\u\.alphacode\{name}")),
        ] {
            assert!(is_trust_store_path(&path), "trust store missed: {path:?}");
        }
        assert!(shell_word_names_trust_store(&format!(
            "~/.alphacode/{name}"
        )));
        assert!(shell_word_names_trust_store(&format!(
            ">{}",
            abs(&["home", "u", ".alphacode", name]).display()
        )));
    }
    if let Ok(dir) = crate::storage::alphacode_dir() {
        for name in ["config.toml", "mcp.json", "devices.json"] {
            assert!(is_trust_store_path(&dir.join(name)), "{name}");
        }
        assert!(!is_trust_store_path(&dir.join("engagement.token")));
    }
}

#[test]
fn lookalike_paths_are_not_trust_stores() {
    use super::{is_trust_store_path, shell_word_names_trust_store};
    for path in [
        abs(&["home", "u", "proj", "config.toml"]),
        abs(&["home", "u", "proj", "fixtures", "mcp.json"]),
        PathBuf::from("devices.json"),
        abs(&["home", "u", ".alphacode", "sessions", "config.toml"]),
        abs(&["home", "u", ".alphacode", "config.toml.bak"]),
    ] {
        assert!(!is_trust_store_path(&path), "lookalike denied: {path:?}");
    }
    assert!(!shell_word_names_trust_store("./config.toml"));
    assert!(!shell_word_names_trust_store("docs/mcp.json"));
}
