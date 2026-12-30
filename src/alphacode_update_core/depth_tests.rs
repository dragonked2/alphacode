//! Depth tests for updater pure logic: version comparison, duration/size
//! estimates, the auto-update gate, update-error taxonomy, git-pull failure
//! summaries, SHA256SUMS parsing/checksum verification, and progress
//! formatting. Everything here is pure: no network, filesystem, or env.

use super::*;
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Version comparison
// ---------------------------------------------------------------------------

#[test]
fn version_newer_major_minor_patch_precedence() {
    assert!(version_is_newer("2.0.0", "1.9.9"));
    assert!(version_is_newer("1.3.0", "1.2.9"));
    assert!(version_is_newer("1.2.4", "1.2.3"));
    assert!(!version_is_newer("1.9.9", "2.0.0"));
    assert!(!version_is_newer("1.2.9", "1.3.0"));
    assert!(!version_is_newer("1.2.3", "1.2.4"));
    assert!(!version_is_newer("1.2.3", "1.2.3"));
    // Numeric, not lexicographic, comparison.
    assert!(version_is_newer("1.10.0", "1.9.0"));
    assert!(version_is_newer("10.0.0", "9.0.0"));
}

#[test]
fn version_prefix_and_missing_components() {
    assert!(version_is_newer("v1.2.4", "1.2.3"));
    assert!(version_is_newer("1.2.4", "v1.2.3"));
    assert!(version_is_newer("v1.2.4", "v1.2.3"));
    // Every leading 'v' is stripped, not just one.
    assert!(version_is_newer("vv1.2.4", "1.2.3"));
    // Missing components read as zero.
    assert!(!version_is_newer("1.2", "1.2.0"));
    assert!(!version_is_newer("1", "1.0.0"));
    assert!(version_is_newer("2", "1.9.9"));
    assert!(version_is_newer("1.3", "1.2.9"));
    // Extra components are ignored.
    assert!(!version_is_newer("1.2.3.9", "1.2.3"));
    assert!(version_is_newer("1.2.4.0", "1.2.3.9"));
    // Leading zeros are plain numbers.
    assert!(!version_is_newer("01.02.03", "1.2.3"));
}

#[test]
fn version_prerelease_and_garbage_components_read_as_zero() {
    // This comparison is semver-ish only: a prerelease suffix makes its
    // component unparseable, so it contributes 0. Pin that behaviour so a
    // future real-semver change is a deliberate, visible decision.
    assert!(!version_is_newer("1.2.3-beta", "1.2.3"));
    assert!(!version_is_newer("1.2.4-rc.1", "1.2.3"));
    assert!(version_is_newer("1.3.0-beta", "1.2.9"));
    assert!(!version_is_newer("1.2.3+build5", "1.2.3"));
    // Uppercase V and surrounding whitespace are not stripped.
    assert!(!version_is_newer("V9.9.9", "1.0.0"));
    assert!(!version_is_newer(" v9.9.9", "1.0.0"));
    // Empty/garbage/negative/overflowing components read as zero.
    assert!(!version_is_newer("", "0.0.0"));
    assert!(version_is_newer("0.0.1", ""));
    assert!(!version_is_newer("a.b.c", "0.0.0"));
    assert!(!version_is_newer("-1.0.0", "0.0.0"));
    assert!(!version_is_newer("4294967296.0.0", "0.0.0"));
    assert!(version_is_newer("4294967295.0.0", "1.0.0"));
}

// ---------------------------------------------------------------------------
// Estimates and formatting
// ---------------------------------------------------------------------------

#[test]
fn duration_estimate_bucket_boundaries() {
    for (secs, expected) in [
        (0, "under 15s"),
        (15, "under 15s"),
        (16, "~30s"),
        (45, "~30s"),
        (46, "~1 min"),
        (90, "~1 min"),
        (91, "~2-3 min"),
        (180, "~2-3 min"),
        (181, "~3-6 min"),
        (360, "~3-6 min"),
        (361, "5+ min"),
        (86_400, "5+ min"),
    ] {
        assert_eq!(
            format_duration_estimate(Duration::from_secs(secs)),
            expected,
            "{secs}s"
        );
    }
    // Sub-second remainders truncate before bucketing.
    assert_eq!(
        format_duration_estimate(Duration::from_millis(15_999)),
        "under 15s"
    );
    assert_eq!(
        format_duration_estimate(Duration::from_millis(45_500)),
        "~30s"
    );
}

#[test]
fn release_estimate_size_buckets() {
    assert_eq!(
        estimate_release_update_duration(0, None),
        Duration::from_secs(10)
    );
    assert_eq!(
        estimate_release_update_duration(15 * MIB, None),
        Duration::from_secs(10)
    );
    assert_eq!(
        estimate_release_update_duration(15 * MIB + 1, None),
        Duration::from_secs(20)
    );
    assert_eq!(
        estimate_release_update_duration(35 * MIB, None),
        Duration::from_secs(20)
    );
    assert_eq!(
        estimate_release_update_duration(35 * MIB + 1, None),
        Duration::from_secs(35)
    );
    assert_eq!(
        estimate_release_update_duration(60 * MIB, None),
        Duration::from_secs(35)
    );
    assert_eq!(
        estimate_release_update_duration(60 * MIB + 1, None),
        Duration::from_secs(50)
    );
    assert_eq!(
        estimate_release_update_duration(u64::MAX, None),
        Duration::from_secs(50)
    );
}

#[test]
fn release_estimate_history_wins_and_floors() {
    // History beats the size bucket in both directions.
    assert_eq!(
        estimate_release_update_duration(500 * MIB, Some(12.0)),
        Duration::from_secs(12)
    );
    assert_eq!(
        estimate_release_update_duration(0, Some(90.0)),
        Duration::from_secs(90)
    );
    // A floor of 5s keeps absurd histories from promising instant updates.
    assert_eq!(
        estimate_release_update_duration(0, Some(0.0)),
        Duration::from_secs(5)
    );
    assert_eq!(
        estimate_release_update_duration(0, Some(-30.0)),
        Duration::from_secs(5)
    );
    assert_eq!(
        estimate_release_update_duration(0, Some(f64::NAN)),
        Duration::from_secs(5)
    );
    // Fractional history rounds to the nearest second.
    assert_eq!(
        estimate_release_update_duration(0, Some(12.4)),
        Duration::from_secs(12)
    );
    assert_eq!(
        estimate_release_update_duration(0, Some(12.5)),
        Duration::from_secs(13)
    );
}

#[test]
fn source_estimate_branches_and_history_floor() {
    assert_eq!(
        estimate_source_update_duration(false, false, None),
        Duration::from_secs(420)
    );
    assert_eq!(
        estimate_source_update_duration(false, true, None),
        Duration::from_secs(420),
        "no repo dominates the previous-build flag"
    );
    assert_eq!(
        estimate_source_update_duration(true, true, None),
        Duration::from_secs(90)
    );
    assert_eq!(
        estimate_source_update_duration(true, false, None),
        Duration::from_secs(180)
    );
    assert_eq!(
        estimate_source_update_duration(false, false, Some(30.0)),
        Duration::from_secs(30)
    );
    assert_eq!(
        estimate_source_update_duration(true, true, Some(1.0)),
        Duration::from_secs(20),
        "source history floors at 20s"
    );
    assert_eq!(
        estimate_source_update_duration(true, true, Some(44.6)),
        Duration::from_secs(45)
    );
}

#[test]
fn update_estimate_background_threshold() {
    let at = update_estimate("s".to_string(), BACKGROUND_UPDATE_THRESHOLD);
    assert!(at.should_background);
    assert_eq!(at.summary, "s");
    assert_eq!(at.duration, BACKGROUND_UPDATE_THRESHOLD);
    let under = update_estimate(
        "s".to_string(),
        BACKGROUND_UPDATE_THRESHOLD - Duration::from_millis(1),
    );
    assert!(!under.should_background);
    assert!(!update_estimate(String::new(), Duration::ZERO).should_background);
    assert!(update_estimate(String::new(), Duration::from_secs(3600)).should_background);
    assert_eq!(BACKGROUND_UPDATE_THRESHOLD, Duration::from_secs(15));
}

#[test]
fn format_bytes_boundaries() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1), "1 B");
    assert_eq!(format_bytes(1023), "1023 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(1536), "1.5 KiB");
    assert_eq!(format_bytes(MIB - 1), "1024.0 KiB");
    assert_eq!(format_bytes(MIB), "1.0 MiB");
    assert_eq!(format_bytes(3 * MIB / 2), "1.5 MiB");
    assert_eq!(format_bytes(1024 * MIB), "1.0 GiB");
    assert_eq!(format_bytes(5 * 1024 * MIB / 2), "2.5 GiB");
    assert!(format_bytes(u64::MAX).ends_with(" GiB"));
}

#[test]
fn progress_bar_percent_and_clamping() {
    let bar =
        |downloaded, total| format_download_progress_bar(DownloadProgress { downloaded, total });
    assert!(bar(0, Some(100)).contains("  0%"), "{}", bar(0, Some(100)));
    assert!(bar(100, Some(100)).contains("100%"));
    // Over-download clamps instead of reporting past 100%.
    let over = bar(250, Some(100));
    assert!(over.contains("100%"), "{over}");
    assert!(!over.contains("250%"), "{over}");
    // Percent rounds to nearest.
    assert!(bar(1, Some(3)).contains(" 33%"));
    assert!(bar(2, Some(3)).contains(" 67%"));
    // The bar itself is always the fixed width.
    for (downloaded, total) in [(0, 10), (5, 10), (10, 10), (99, 10)] {
        let text = bar(downloaded, Some(total));
        let filled = text.matches('█').count();
        let empty = text.matches('░').count();
        assert_eq!(filled + empty, DOWNLOAD_PROGRESS_BAR_WIDTH, "{text}");
    }
    assert_eq!(bar(0, Some(10)).matches('█').count(), 0);
    assert_eq!(bar(10, Some(10)).matches('░').count(), 0);
}

#[test]
fn progress_bar_unknown_or_zero_total() {
    assert_eq!(
        format_download_progress_bar(DownloadProgress {
            downloaded: 0,
            total: None
        }),
        "Downloading update... 0 B downloaded"
    );
    // A zero total is treated as unknown, never a division by zero.
    assert_eq!(
        format_download_progress_bar(DownloadProgress {
            downloaded: 2048,
            total: Some(0)
        }),
        "Downloading update... 2.0 KiB downloaded"
    );
}

// ---------------------------------------------------------------------------
// Auto-update gate
// ---------------------------------------------------------------------------

#[test]
fn auto_update_gate_exhaustive_table() {
    // All 16 input combinations: the first blocking condition in
    // disabled -> release -> checkout -> throttled order is reported.
    for bits in 0..16u8 {
        let gate = AutoUpdateGate {
            disabled_by_env: bits & 1 != 0,
            release_build: bits & 2 != 0,
            running_inside_checkout: bits & 4 != 0,
            throttled: bits & 8 != 0,
        };
        let expected = if gate.disabled_by_env {
            Some(AutoUpdateSkipReason::DisabledByEnv)
        } else if !gate.release_build {
            Some(AutoUpdateSkipReason::NotAReleaseBuild)
        } else if gate.running_inside_checkout {
            Some(AutoUpdateSkipReason::RunningFromCheckout)
        } else if gate.throttled {
            Some(AutoUpdateSkipReason::Throttled)
        } else {
            None
        };
        assert_eq!(auto_update_skip_reason(gate), expected, "{gate:?}");
    }
    // The all-default gate is a dev build, so it reports NotAReleaseBuild
    // rather than silently allowing the check.
    assert_eq!(
        auto_update_skip_reason(AutoUpdateGate::default()),
        Some(AutoUpdateSkipReason::NotAReleaseBuild)
    );
}

// ---------------------------------------------------------------------------
// Asset naming
// ---------------------------------------------------------------------------

#[test]
fn archive_name_recognition_table() {
    for name in [
        "alphacode-linux-x86_64.tar.gz",
        "alphacode-windows-x86_64.zip",
        ".zip",
        "a.tar.gz",
    ] {
        assert!(is_archive_name(name), "{name}");
    }
    for name in [
        "SHA256SUMS",
        "alphacode-linux-x86_64.tar.gz.sha256",
        "alphacode-windows-x86_64.ZIP",
        "alphacode-linux-x86_64.tgz",
        "alphacode-linux-x86_64.zip ",
        "alphacode-linux-x86_64",
        "",
    ] {
        assert!(!is_archive_name(name), "{name:?}");
    }
}

#[test]
fn asset_naming_is_self_consistent() {
    assert_eq!(get_asset_name(), get_asset_stem());
    assert!(get_asset_stem().starts_with("alphacode-"));
    assert!(!get_asset_stem().contains('.'));
    assert!(matches!(get_asset_extension(), "zip" | "tar.gz"));
    assert_eq!(
        get_asset_filename(),
        format!("{}.{}", get_asset_stem(), get_asset_extension())
    );
    assert!(is_archive_name(&get_asset_filename()));
    assert!(!is_archive_name(&format!(
        "{}.sha256",
        get_asset_filename()
    )));
}

#[test]
fn github_release_json_contract() {
    let release: GitHubRelease = serde_json::from_str(
        r#"{
            "tag_name": "v1.2.3",
            "name": "Release",
            "html_url": "https://example.invalid/r",
            "published_at": null,
            "target_commitish": "main",
            "assets": [
                {"name": "a.zip", "browser_download_url": "https://example.invalid/a", "size": 42, "future": true}
            ],
            "future_field": {"nested": 1}
        }"#,
    )
    .expect("release payload parses");
    assert_eq!(release.tag_name, "v1.2.3");
    assert_eq!(release.assets.len(), 1);
    assert_eq!(release.assets[0].name, "a.zip");
    assert_eq!(release.assets[0]._size, 42);

    // target_commitish defaults when absent; the rest are required.
    let release: GitHubRelease =
        serde_json::from_str(r#"{"tag_name": "v1", "html_url": "u", "assets": []}"#)
            .expect("minimal release parses");
    assert_eq!(release._target_commitish, "");
    assert!(release.assets.is_empty());
    assert!(serde_json::from_str::<GitHubRelease>(r#"{"html_url": "u", "assets": []}"#).is_err());
    assert!(serde_json::from_str::<GitHubRelease>(r#"{"tag_name": "v1", "assets": []}"#).is_err());
    assert!(
        serde_json::from_str::<GitHubRelease>(r#"{"tag_name": "v1", "html_url": "u"}"#).is_err()
    );
    assert!(
        serde_json::from_str::<GitHubRelease>(r#"{"tag_name": 3, "html_url": "u", "assets": []}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<GitHubAsset>(r#"{"name": "a", "browser_download_url": "u"}"#)
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// Error taxonomy: summarize_update_error
// ---------------------------------------------------------------------------

#[test]
fn error_taxonomy_transport_mappings() {
    for (input, expected) in [
        ("dns error: failed to lookup address", "DNS lookup failed"),
        ("failed to lookup address information", "DNS lookup failed"),
        ("Name or service not known", "DNS lookup failed"),
        ("operation timed out", "GitHub timed out"),
        ("request timeout after 15s", "GitHub timed out"),
        (
            "connection refused (os error 111)",
            "could not reach GitHub",
        ),
        ("connection reset by peer", "could not reach GitHub"),
        ("network is unreachable", "could not reach GitHub"),
        ("tcp connect error: broken pipe", "could not reach GitHub"),
        (
            "invalid peer certificate: expired",
            "TLS error reaching GitHub",
        ),
        ("tls handshake failure", "TLS error reaching GitHub"),
        ("ssl routines: wrong version", "TLS error reaching GitHub"),
    ] {
        assert_eq!(summarize_update_error(input), expected, "{input:?}");
    }
}

#[test]
fn error_taxonomy_install_mappings() {
    for (input, expected) in [
        (
            "checksum mismatch for asset",
            "download failed checksum verification",
        ),
        (
            "SHA256SUMS does not list asset (checksum)",
            "download failed checksum verification",
        ),
        (
            "Permission denied (os error 13)",
            "no permission to install the update",
        ),
        (
            "Read-only file system",
            "no permission to install the update",
        ),
        ("failed: os error 13", "no permission to install the update"),
        ("No space left on device", "not enough disk space"),
        ("cargo build failed: see log", "cargo build failed"),
        (
            "No asset found for platform: x",
            "no release build for this platform",
        ),
        ("no releases found", "no releases published yet"),
    ] {
        assert_eq!(summarize_update_error(input), expected, "{input:?}");
    }
}

#[test]
fn error_taxonomy_is_case_insensitive() {
    assert_eq!(summarize_update_error("DNS ERROR"), "DNS lookup failed");
    assert_eq!(summarize_update_error("TIMED OUT"), "GitHub timed out");
    assert_eq!(
        summarize_update_error("CHECKSUM MISMATCH"),
        "download failed checksum verification"
    );
    assert_eq!(
        summarize_update_error("PERMISSION DENIED"),
        "no permission to install the update"
    );
}

#[test]
fn error_taxonomy_precedence_when_causes_compete() {
    // DNS outranks timeout; timeout outranks connection failures; checksum
    // outranks permission. The first matching rule in the table wins.
    assert_eq!(
        summarize_update_error("dns error after request timed out"),
        "DNS lookup failed"
    );
    assert_eq!(
        summarize_update_error("connection refused: timed out"),
        "GitHub timed out"
    );
    assert_eq!(
        summarize_update_error("checksum write hit permission denied"),
        "download failed checksum verification"
    );
    assert_eq!(
        summarize_update_error("permission denied: no space left"),
        "no permission to install the update"
    );
}

#[test]
fn error_summary_wrapper_stripping() {
    assert_eq!(summarize_update_error("Update failed: boom"), "boom");
    assert_eq!(summarize_update_error("Update check failed: boom"), "boom");
    assert_eq!(summarize_update_error("Check failed: boom"), "boom");
    assert_eq!(
        summarize_update_error("Update failed: Check failed: Update failed: boom"),
        "boom"
    );
    assert_eq!(summarize_update_error("  Update failed:   boom  "), "boom");
    // A wrapper with nothing after it degrades to the unknown placeholder.
    assert_eq!(summarize_update_error("Update failed:"), "unknown error");
    assert_eq!(summarize_update_error(""), "unknown error");
    assert_eq!(summarize_update_error("   \n  \n"), "unknown error");
    // Non-wrapper prefixes are left alone.
    assert_eq!(
        summarize_update_error("Download failed: boom"),
        "Download failed: boom"
    );
}

#[test]
fn error_summary_multiline_rules() {
    // Only DNS is hunted on later lines; other known causes must be on the
    // first line to be mapped.
    assert_eq!(
        summarize_update_error("request failed\nconnection refused"),
        "request failed"
    );
    assert_eq!(
        summarize_update_error("request failed\ncaused by:\n  dns error here"),
        "DNS lookup failed"
    );
    assert_eq!(
        summarize_update_error("\n\n  first real line\nsecond line"),
        "first real line"
    );
    // A known cause on the first line wins over a DNS mention below.
    assert_eq!(
        summarize_update_error("checksum mismatch\ndns error"),
        "download failed checksum verification"
    );
}

#[test]
fn error_summary_clause_trimming() {
    assert_eq!(
        summarize_update_error("something broke. Extra context follows here"),
        "something broke"
    );
    assert_eq!(
        summarize_update_error("something broke."),
        "something broke"
    );
    assert_eq!(
        summarize_update_error("something broke:"),
        "something broke"
    );
    assert_eq!(
        summarize_update_error("something broke..."),
        "something broke"
    );
    // A period without a following space is not a clause boundary.
    assert_eq!(
        summarize_update_error("version 1.2 broke"),
        "version 1.2 broke"
    );
}

#[test]
fn error_summary_truncation_boundaries() {
    let exact = "a".repeat(UPDATE_ERROR_SUMMARY_MAX_CHARS);
    assert_eq!(summarize_update_error(&exact), exact);
    let over = "a".repeat(UPDATE_ERROR_SUMMARY_MAX_CHARS + 1);
    let summary = summarize_update_error(&over);
    assert_eq!(summary.chars().count(), UPDATE_ERROR_SUMMARY_MAX_CHARS);
    assert!(summary.ends_with('…'));
    // Truncation counts chars, not bytes: multibyte text stays intact.
    let unicode = "é".repeat(UPDATE_ERROR_SUMMARY_MAX_CHARS + 10);
    let summary = summarize_update_error(&unicode);
    assert_eq!(summary.chars().count(), UPDATE_ERROR_SUMMARY_MAX_CHARS);
    assert!(summary.starts_with("ééé"));
    // A trailing space at the cut point is trimmed before the ellipsis.
    let spaced = format!("{} {}", "a".repeat(70), "b".repeat(10));
    let summary = summarize_update_error(&spaced);
    assert!(!summary.contains(" …"), "{summary}");
    assert!(summary.ends_with('…'));
}

// ---------------------------------------------------------------------------
// Git pull failure summaries
// ---------------------------------------------------------------------------

#[test]
fn git_pull_divergence_phrases() {
    for stderr in [
        "fatal: Need to specify how to reconcile divergent branches.",
        "fatal: Not possible to fast-forward, aborting.",
        "fatal: refusing to merge unrelated histories",
        "Your branch and 'origin/main' have diverged,",
        "hint: stuff\nfatal: have diverged\nmore",
    ] {
        assert!(git_pull_failure_is_divergence(stderr), "{stderr:?}");
        assert_eq!(
            summarize_git_pull_failure(stderr.as_bytes()),
            GIT_PULL_DIVERGED_SUMMARY,
            "{stderr:?}"
        );
    }
    // Matching is case-sensitive.
    assert!(!git_pull_failure_is_divergence("Have Diverged"));
    assert!(!git_pull_failure_is_divergence(""));
    assert!(!git_pull_failure_is_divergence("fatal: no upstream"));
}

#[test]
fn git_pull_summary_line_selection() {
    assert_eq!(summarize_git_pull_failure(b""), "git pull failed");
    assert_eq!(summarize_git_pull_failure(b"  \n \n"), "git pull failed");
    assert_eq!(
        summarize_git_pull_failure(b"hint: only hints here\nhint: more\n"),
        "git pull failed"
    );
    assert_eq!(
        summarize_git_pull_failure(
            b"fatal: There is no tracking information for the current branch.\n"
        ),
        "git pull failed: current branch has no upstream tracking branch"
    );
    assert_eq!(
        summarize_git_pull_failure(b"\n\nfatal: repository not found\n"),
        "git pull failed: repository not found"
    );
    // Only the exact lowercase "fatal: " prefix is stripped.
    assert_eq!(
        summarize_git_pull_failure(b"Fatal: repository not found\n"),
        "git pull failed: Fatal: repository not found"
    );
    assert_eq!(
        summarize_git_pull_failure(b"error: cannot lock ref\n"),
        "git pull failed: error: cannot lock ref"
    );
    // A bare "git pull failed" line is not double-prefixed.
    assert_eq!(
        summarize_git_pull_failure(b"git pull failed\n"),
        "git pull failed"
    );
    assert_eq!(
        summarize_git_pull_failure(b"GIT PULL FAILED\n"),
        "git pull failed"
    );
}

#[test]
fn git_pull_summary_invalid_utf8_is_lossy() {
    let summary = summarize_git_pull_failure(b"fatal: bad \xff\xfe bytes\n");
    assert!(summary.starts_with("git pull failed: bad "), "{summary}");
    assert!(summary.contains('\u{fffd}'), "{summary}");
}

#[test]
fn divergence_summary_recognition_is_exact() {
    assert!(summary_is_divergence(GIT_PULL_DIVERGED_SUMMARY));
    assert!(!summary_is_divergence(&format!(
        "{GIT_PULL_DIVERGED_SUMMARY} "
    )));
    assert!(!summary_is_divergence("git pull failed"));
    assert!(!summary_is_divergence(""));
    // summarize_update_error preserves the divergence summary even wrapped.
    assert_eq!(
        summarize_update_error(&format!("Check failed: {GIT_PULL_DIVERGED_SUMMARY}")),
        GIT_PULL_DIVERGED_SUMMARY
    );
}

// ---------------------------------------------------------------------------
// SHA256SUMS parsing
// ---------------------------------------------------------------------------

fn digest_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[test]
fn sha256sums_comments_blanks_and_crlf() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let contents =
        format!("# release checksums\r\n\r\n{a}  one.tar.gz\r\n   # indented\n{b}\ttwo.zip\n");
    let sums = parse_sha256sums(&contents).expect("manifest parses");
    assert_eq!(sums.len(), 2);
    assert_eq!(sums["one.tar.gz"], a);
    assert_eq!(sums["two.zip"], b);
    assert!(parse_sha256sums("").unwrap().is_empty());
    assert!(parse_sha256sums("# only a comment\n\n").unwrap().is_empty());
}

#[test]
fn sha256sums_normalizes_digest_and_binary_marker() {
    let upper = "AB".repeat(32);
    let sums = parse_sha256sums(&format!("{upper} *asset.zip\n")).unwrap();
    assert_eq!(sums["asset.zip"], "ab".repeat(32));
    // Every leading '*' is stripped from the filename.
    let sums = parse_sha256sums(&format!("{} **asset.zip\n", "c".repeat(64))).unwrap();
    assert!(sums.contains_key("asset.zip"));
    // Filename case and paths are preserved verbatim.
    let sums = parse_sha256sums(&format!("{}  Dir/Asset.ZIP\n", "d".repeat(64))).unwrap();
    assert!(sums.contains_key("Dir/Asset.ZIP"));
}

#[test]
fn sha256sums_rejects_malformed_lines_with_line_numbers() {
    let good = format!("{}  one\n", "a".repeat(64));
    // Missing filename.
    let err = parse_sha256sums(&format!("{good}{}\n", "b".repeat(64)))
        .unwrap_err()
        .to_string();
    assert!(err.contains("line 2"), "{err}");
    assert!(err.contains("missing filename"), "{err}");
    // Extra token.
    let err = parse_sha256sums(&format!("{}  one extra\n", "a".repeat(64)))
        .unwrap_err()
        .to_string();
    assert!(err.contains("line 1"), "{err}");
    // Digest too short / too long / non-hex.
    for digest in ["a".repeat(63), "a".repeat(65), "g".repeat(64)] {
        let err = parse_sha256sums(&format!("{digest}  one\n"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid SHA256 digest"), "{err}");
    }
    // Comment lines still count toward line numbers.
    let err = parse_sha256sums("# header\nnot-a-digest  one\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn sha256sums_rejects_duplicates() {
    let a = "a".repeat(64);
    let err = parse_sha256sums(&format!("{a}  one\n{a}  one\n"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate entry for one"), "{err}");
    // Duplicates are detected after '*' normalization too.
    let err = parse_sha256sums(&format!("{a}  one\n{} *one\n", "b".repeat(64)))
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate"), "{err}");
    // Same digest under different names is fine.
    let sums = parse_sha256sums(&format!("{a}  one\n{a}  two\n")).unwrap();
    assert_eq!(sums.len(), 2);
}

// ---------------------------------------------------------------------------
// Checksum verification
// ---------------------------------------------------------------------------

#[test]
fn checksum_exact_match_and_case_insensitive_digest() {
    let bytes = b"release-bytes";
    let sums = format!("{}  asset.tar.gz\n", digest_of(bytes).to_uppercase());
    verify_asset_checksum_text(&sums, "asset.tar.gz", bytes).unwrap();
    // Empty payload has the well-known empty SHA-256.
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    verify_asset_checksum_text(&format!("{empty}  asset\n"), "asset", b"").unwrap();
}

#[test]
fn checksum_exact_mismatch_names_expected_and_actual() {
    let bytes = b"release-bytes";
    let wrong = "0".repeat(64);
    let err = verify_asset_checksum_text(&format!("{wrong}  asset.zip\n"), "asset.zip", bytes)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Checksum mismatch for asset.zip"), "{err}");
    assert!(err.contains(&wrong), "{err}");
    assert!(err.contains(&digest_of(bytes)), "{err}");
}

#[test]
fn checksum_fuzzy_extension_matching() {
    let bytes = b"release-bytes";
    let digest = digest_of(bytes);
    // The manifest may carry a different extension than the downloaded
    // asset; matching falls back to the shared base name.
    for (listed, asset) in [
        ("asset.sh", "asset.zip"),
        ("asset.zip", "asset.tar.gz"),
        ("asset.tar.gz", "asset.exe"),
        ("asset.exe", "asset.sha256"),
        ("asset.sha256", "asset.zip"),
        ("asset", "asset.zip"),
    ] {
        let sums = format!("{digest}  {listed}\n");
        verify_asset_checksum_text(&sums, asset, bytes)
            .unwrap_or_else(|err| panic!("{listed} vs {asset}: {err}"));
    }
}

#[test]
fn checksum_fuzzy_match_still_requires_the_digest() {
    // A base-name match with the wrong digest is not accepted, and is
    // reported as "not listed" rather than a mismatch.
    let sums = format!("{}  asset.sh\n", "0".repeat(64));
    let err = verify_asset_checksum_text(&sums, "asset.zip", b"release-bytes")
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not list asset.zip"), "{err}");
    // A different base name never matches, even with the right digest.
    let sums = format!("{}  other.zip\n", digest_of(b"release-bytes"));
    let err = verify_asset_checksum_text(&sums, "asset.zip", b"release-bytes")
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not list asset.zip"), "{err}");
    assert!(err.contains("other.zip"), "{err}");
    assert!(err.contains("checked 1 entries"), "{err}");
}

#[test]
fn checksum_missing_asset_and_empty_manifest() {
    let err = verify_asset_checksum_text("", "asset.zip", b"x")
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not list asset.zip"), "{err}");
    assert!(err.contains("checked 0 entries"), "{err}");
    // A malformed manifest propagates the parse error, not a mismatch.
    let err = verify_asset_checksum_text("bogus  asset.zip\n", "asset.zip", b"x")
        .unwrap_err()
        .to_string();
    assert!(err.contains("invalid SHA256 digest"), "{err}");
}
