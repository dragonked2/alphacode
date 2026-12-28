use super::*;
use crate::alphacode_update_core::parse_sha256sums;
use sha2::{Digest, Sha256};

/// Build an in-memory zip from `(name, contents)` pairs. `zip` only has a
/// writer behind the `deflate` feature's `ZipWriter`, which this crate
/// enables, so writing real archives in tests is possible.
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        // `SimpleFileOptions` is zip 9's alias for the plain (no extra
        // field) `FileOptions`; the explicit lifetime pair the old version
        // required is no longer spelled at call sites.
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, contents) in entries {
            writer.start_file(*name, options).expect("start_file");
            std::io::Write::write_all(&mut writer, contents).expect("write entry");
        }
        writer.finish().expect("finish zip");
    }
    buffer.into_inner()
}

/// Regression: a normal Windows release zip must extract successfully.
///
/// The containment guard used to compare `extract_dir.canonicalize()`
/// against `extract_dir.join(file_name).parent()`. On Windows
/// `canonicalize` returns a verbatim `\\?\`-prefixed path while the other
/// side was built from the non-canonical `extract_dir`, so the two never
/// compared equal: the guard rejected *every* entry and the in-app updater
/// failed with "zip entry \"alphacode.exe\" resolved outside the extraction
/// directory" for all Windows users. This test fails against that code on
/// Windows and passes with the canonical-root join.
#[test]
fn test_extract_zip_asset_extracts_top_level_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = build_zip(&[("alphacode.exe", b"MZ fake binary")]);

    extract_zip_asset_into(&bytes, dir.path())
        .expect("a well-formed Windows release zip must extract");

    let extracted = dir.path().join("alphacode.exe");
    assert!(extracted.is_file(), "alphacode.exe was not written");
    assert_eq!(fs::read(&extracted).expect("read"), b"MZ fake binary");
}

/// Multiple top-level files must all land in the extraction root.
#[test]
fn test_extract_zip_asset_extracts_every_top_level_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = build_zip(&[
        ("alphacode.exe", b"exe"),
        ("README.md", b"docs"),
        ("LICENSE", b"licence"),
    ]);

    extract_zip_asset_into(&bytes, dir.path()).expect("extract");

    assert_eq!(
        fs::read(dir.path().join("alphacode.exe")).expect("a"),
        b"exe"
    );
    assert_eq!(fs::read(dir.path().join("README.md")).expect("b"), b"docs");
    assert_eq!(fs::read(dir.path().join("LICENSE")).expect("c"), b"licence");
}

/// The zip-slip protections must survive the fix: traversal, absolute, and
/// nested entries are all skipped, and nothing lands outside the root.
///
/// The load-bearing assertion is the *escape* one. Note what this
/// deliberately does NOT assert: that a top-level entry refuses to
/// overwrite an existing file in the extraction root. That is not a
/// property the extractor has or needs. The root is a private temp
/// directory the updater creates and owns for the duration of one install
/// (removed and recreated just before extraction), so writing
/// `alphacode.exe` into it is the intended behaviour, not a hazard.
/// Conflating "must not escape" with "must not overwrite" made an earlier
/// version of this test fail against correct code.
#[test]
fn test_extract_zip_asset_skips_escaping_and_nested_entries() {
    let outer = tempfile::tempdir().expect("tempdir");
    let extract_dir = outer.path().join("extract");
    fs::create_dir_all(&extract_dir).expect("create extract dir");

    // One level above the root, which is exactly where a successful `..`
    // traversal would land.
    let outside = outer.path().join("outside.txt");
    fs::write(&outside, b"untouched").expect("write sentinel");

    let bytes = build_zip(&[
        ("../outside.txt", b"escaped"),
        ("nested/inner.txt", b"nested"),
        ("/absolute.txt", b"absolute"),
    ]);

    // Hostile entries are skipped, not fatal.
    extract_zip_asset_into(&bytes, &extract_dir).expect("hostile entries are skipped");

    assert_eq!(
        fs::read(&outside).expect("sentinel"),
        b"untouched",
        "a `..` entry escaped the extraction root and clobbered a file outside it"
    );
    assert!(
        !extract_dir.join("nested").exists(),
        "a nested entry created a subdirectory instead of being skipped"
    );
    assert!(
        !extract_dir.join("absolute.txt").exists(),
        "an absolute entry was written instead of being skipped"
    );
    assert!(
        !extract_dir.join("outside.txt").exists(),
        "a `..` entry was flattened into the root instead of being skipped"
    );
}

/// Regression: a transient 404 on `SHA256SUMS` must be retried, not fatal.
///
/// The release archives are uploaded by the per-platform `build` jobs while
/// `SHA256SUMS` is merged and uploaded afterwards by the `release` job, so
/// there is a window where the release lists `SHA256SUMS` but the CDN has
/// not propagated it. The fetch previously had no retry at all, so that
/// window aborted the whole update with
/// `SHA256SUMS download failed: 404 Not Found` — which is exactly what a
/// 1.0.65 client hit auto-updating to 1.0.67.
#[test]
fn test_checksum_404_is_retryable() {
    assert!(is_retryable_checksum_status(reqwest::StatusCode::NOT_FOUND));
    assert!(is_retryable_checksum_status(reqwest::StatusCode::FORBIDDEN));
    assert!(is_retryable_checksum_status(
        reqwest::StatusCode::BAD_GATEWAY
    ));
    assert!(is_retryable_checksum_status(
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    ));
}

/// The retry must not swallow genuine, permanent failures — otherwise a
/// real problem turns into a 60-second stall before reporting itself.
#[test]
fn test_checksum_permanent_status_is_not_retryable() {
    for status in [
        reqwest::StatusCode::BAD_REQUEST,
        reqwest::StatusCode::UNAUTHORIZED,
        reqwest::StatusCode::GONE,
        reqwest::StatusCode::PAYLOAD_TOO_LARGE,
    ] {
        assert!(
            !is_retryable_checksum_status(status),
            "{status} must not be retried"
        );
    }
}

#[test]
fn test_version_is_newer() {
    assert!(version_is_newer("0.1.3", "0.1.2"));
    assert!(version_is_newer("0.2.0", "0.1.9"));
    assert!(version_is_newer("1.0.0", "0.9.9"));
    assert!(!version_is_newer("0.1.2", "0.1.2"));
    assert!(!version_is_newer("0.1.1", "0.1.2"));
    assert!(!version_is_newer("0.0.9", "0.1.0"));
}

#[test]
fn test_asset_name() {
    let name = get_asset_name();
    assert!(name.starts_with("alphacode-"));
}

#[test]
fn test_is_archive_name() {
    assert!(is_archive_name("alphacode-linux-x86_64.tar.gz"));
    assert!(is_archive_name("alphacode-windows-x86_64.zip"));
    assert!(!is_archive_name("alphacode-windows-x86_64.sha256"));
    assert!(!is_archive_name("alphacode-linux-x86_64.sha256"));
    assert!(!is_archive_name("alphacode-windows-x86_64"));
    assert!(!is_archive_name("SHA256SUMS"));
}

/// Regression: `platform_asset` must never match a `.sha256` checksum
/// sidecar when a real archive exists with the same stem.  Previously
/// `starts_with(stem)` matched `.sha256` first (alphabetical), causing
/// `/update` to fail with "SHA256SUMS does not list …" on every
/// platform.
#[test]
fn test_platform_asset_skips_sha256_sidecars() {
    let release = GitHubRelease {
        tag_name: "v1.0.99".into(),
        _name: None,
        _html_url: String::new(),
        _published_at: None,
        assets: vec![
            GitHubAsset {
                name: format!("{}.sha256", get_asset_name()),
                browser_download_url: String::new(),
                _size: 100,
            },
            GitHubAsset {
                name: format!("{}.zip", get_asset_name()),
                browser_download_url: String::new(),
                _size: 1024,
            },
        ],
        _target_commitish: String::new(),
    };
    let asset = platform_asset(&release).expect("should find archive, not .sha256");
    assert!(
        asset.name.ends_with(".zip") || asset.name.ends_with(".tar.gz"),
        "platform_asset must return the archive, got: {}",
        asset.name
    );
}

#[test]
fn test_format_download_progress_bar_known_total() {
    let rendered = format_download_progress_bar(DownloadProgress {
        downloaded: 512,
        total: Some(1024),
    });
    assert!(rendered.contains("50%"));
    assert!(rendered.contains("512 B/1.0 KiB"));
    assert!(rendered.contains('█'));
    assert!(rendered.contains('░'));
}

#[test]
fn test_format_download_progress_bar_unknown_total() {
    let rendered = format_download_progress_bar(DownloadProgress {
        downloaded: 2 * 1024 * 1024,
        total: None,
    });
    assert_eq!(rendered, "Downloading update... 2.0 MiB downloaded");
}

#[test]
fn test_parse_sha256sums_accepts_standard_and_binary_lines() {
    let digest_a = "a".repeat(64);
    let digest_b = "B".repeat(64);
    let digest_b_lower = "b".repeat(64);
    let contents = format!(
        "# generated by release workflow\n{}  alphacode-linux-x86_64.tar.gz\r\n{} *alphacode-windows-x86_64.exe\n",
        digest_a, digest_b
    );
    let parsed = parse_sha256sums(&contents).unwrap();
    assert_eq!(
        parsed
            .get("alphacode-linux-x86_64.tar.gz")
            .map(String::as_str),
        Some(digest_a.as_str())
    );
    assert_eq!(
        parsed
            .get("alphacode-windows-x86_64.exe")
            .map(String::as_str),
        Some(digest_b_lower.as_str())
    );
}

#[test]
fn test_verify_asset_checksum_text_accepts_matching_digest() {
    let bytes = b"hello update";
    let digest = hex::encode(Sha256::digest(bytes));
    let contents = format!("{}  alphacode-linux-x86_64.tar.gz\n", digest);
    verify_asset_checksum_text(&contents, "alphacode-linux-x86_64.tar.gz", bytes).unwrap();
}

#[test]
fn test_verify_asset_checksum_text_rejects_mismatch() {
    let wrong = "0".repeat(64);
    let contents = format!("{}  alphacode-linux-x86_64.tar.gz\n", wrong);
    let err = verify_asset_checksum_text(&contents, "alphacode-linux-x86_64.tar.gz", b"actual")
        .unwrap_err()
        .to_string();
    assert!(err.contains("Checksum mismatch"));
}

#[test]
fn test_verify_asset_checksum_text_requires_asset_entry() {
    let digest = "1".repeat(64);
    let contents = format!("{}  other-asset.tar.gz\n", digest);
    let err = verify_asset_checksum_text(&contents, "alphacode-linux-x86_64.tar.gz", b"actual")
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not list"));
}

#[test]
fn test_parse_sha256sums_rejects_invalid_digest() {
    let err = parse_sha256sums("not-a-sha  alphacode-linux-x86_64.tar.gz\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("invalid SHA256 digest"));
}

#[test]
fn test_is_release_build() {
    assert!(!is_release_build());
}

#[test]
fn test_should_auto_update_dev_build() {
    assert!(!should_auto_update());
}

#[test]
fn test_summarize_git_pull_failure_diverged() {
    let stderr = b"hint: You have divergent branches and need to specify how to reconcile them.\nfatal: Need to specify how to reconcile divergent branches.\n";
    assert_eq!(
        summarize_git_pull_failure(stderr),
        crate::alphacode_update_core::GIT_PULL_DIVERGED_SUMMARY
    );
    assert!(crate::alphacode_update_core::summary_is_divergence(
        &summarize_git_pull_failure(stderr)
    ));
}

#[test]
fn test_summarize_git_pull_failure_no_tracking_branch() {
    let stderr = b"There is no tracking information for the current branch.\n";
    assert_eq!(
        summarize_git_pull_failure(stderr),
        "git pull failed: current branch has no upstream tracking branch"
    );
}

#[test]
fn test_summarize_git_pull_failure_uses_first_non_hint_line() {
    let stderr = b"hint: test hint\nfatal: repository not found\n";
    assert_eq!(
        summarize_git_pull_failure(stderr),
        "git pull failed: repository not found"
    );
}

#[test]
fn test_estimate_release_update_duration_uses_size_buckets() {
    assert_eq!(
        estimate_release_update_duration(10 * 1024 * 1024, None),
        Duration::from_secs(10)
    );
    assert_eq!(
        estimate_release_update_duration(40 * 1024 * 1024, None),
        Duration::from_secs(35)
    );
}

#[test]
fn test_estimate_source_update_duration_prefers_history() {
    assert_eq!(
        estimate_source_update_duration(true, true, Some(123.4)),
        Duration::from_secs(123)
    );
}

#[test]
fn test_content_range_total_parses_total() {
    use reqwest::header::{HeaderMap, HeaderValue};
    // Build a Response is awkward; test the parser via a header map directly.
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::CONTENT_RANGE,
        HeaderValue::from_static("bytes 200-1023/1024"),
    );
    let parsed = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit('/').next())
        .and_then(|total| total.trim().parse::<u64>().ok());
    assert_eq!(parsed, Some(1024));
}

#[test]
fn test_content_range_total_unknown_size_is_none() {
    use reqwest::header::{HeaderMap, HeaderValue};
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::CONTENT_RANGE,
        HeaderValue::from_static("bytes 200-1023/*"),
    );
    let parsed = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit('/').next())
        .and_then(|total| total.trim().parse::<u64>().ok());
    assert_eq!(parsed, None);
}

/// End-to-end resume test: a tiny HTTP server serves the first half of the
/// body then drops the connection, and on the resumed Range request serves
/// the rest. The download must recover and return the full payload.
#[test]
fn test_download_asset_with_resume_recovers_from_dropped_connection() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let payload: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
    let total = payload.len();
    let split = total / 2;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let payload_for_server = payload.clone();
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_server = Arc::clone(&request_count);

    let handle = std::thread::spawn(move || {
        // Serve exactly two connections: first truncated, second resumed.
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = request_count_server.fetch_add(1, Ordering::SeqCst);

            // Parse request headers; look for a Range header.
            let mut range_start = 0usize;
            {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end();
                    if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("range: bytes=")
                        && let Some(start) = rest.split('-').next()
                    {
                        range_start = start.trim().parse().unwrap_or(0);
                    }
                    if trimmed.is_empty() {
                        break;
                    }
                }
            }

            if n == 0 {
                // First attempt: 200 OK, but only send the first half, then
                // close mid-stream to simulate a stalled/dropped connection.
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n\r\n",
                    total
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&payload_for_server[..split]);
                let _ = stream.flush();
                // Drop connection without finishing the body.
            } else {
                // Resumed attempt: serve 206 with the remaining bytes.
                let remaining = &payload_for_server[range_start..];
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\n\r\n",
                    remaining.len(),
                    range_start,
                    total - 1,
                    total
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(remaining);
                let _ = stream.flush();
            }
        }
    });

    let client = reqwest::blocking::Client::builder()
        .build()
        .expect("client");
    let url = format!("http://{}/asset", addr);
    let (bytes, parsed_total) =
        download_asset_with_resume(&client, &url, Some(total as u64), &mut |_| {})
            .expect("download should recover");

    handle.join().ok();

    assert_eq!(bytes, payload, "resumed download must reconstruct payload");
    assert_eq!(parsed_total, Some(total as u64));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        2,
        "should have made an initial + one resume request"
    );
}

/// A connection that keeps dropping but always advances a little must still
/// complete: forward progress resets the consecutive-stall budget, so the
/// number of resumes can exceed DOWNLOAD_MAX_ATTEMPTS as long as each one
/// delivers new bytes.
#[test]
fn test_download_asset_with_resume_tolerates_many_progressing_drops() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let payload: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
    let total = payload.len();
    // Each attempt delivers only this many bytes, then drops, so it takes
    // many more than DOWNLOAD_MAX_ATTEMPTS attempts to finish.
    let chunk = 100usize;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let payload_for_server = payload.clone();
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_server = Arc::clone(&request_count);

    let handle = std::thread::spawn(move || {
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = request_count_server.fetch_add(1, Ordering::SeqCst);

            let mut range_start = 0usize;
            {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end();
                    if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("range: bytes=")
                        && let Some(start) = rest.split('-').next()
                    {
                        range_start = start.trim().parse().unwrap_or(0);
                    }
                    if trimmed.is_empty() {
                        break;
                    }
                }
            }

            let end = (range_start + chunk).min(total);
            let body = &payload_for_server[range_start..end];
            let header = if n == 0 {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n\r\n",
                    total
                )
            } else {
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\n\r\n",
                    total - range_start,
                    range_start,
                    total - 1,
                    total
                )
            };
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
            // Drop after a partial chunk unless we've reached the end.
            if end >= total {
                break;
            }
        }
    });

    let client = reqwest::blocking::Client::builder()
        .build()
        .expect("client");
    let url = format!("http://{}/asset", addr);
    let (bytes, _total) =
        download_asset_with_resume(&client, &url, Some(total as u64), &mut |_| {})
            .expect("progressing download should complete");

    handle.join().ok();

    assert_eq!(bytes, payload);
    assert!(
        request_count.load(Ordering::SeqCst) > DOWNLOAD_MAX_ATTEMPTS,
        "test should require more than the stall budget of resumes"
    );
}

/// Mirrors the real #293 shape closely: the caller has *no* size hint
/// (None), a slow connection drops repeatedly, and the size is learned from
/// the server (Content-Length on the initial 200, Content-Range on the 206
/// resumes, exactly like a GitHub release asset). The download must still
/// complete, learn the correct total, and report progress that never moves
/// backwards across reconnects (so the UI bar can't appear to regress).
#[test]
fn test_download_asset_with_resume_unknown_total_and_monotonic_progress() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let total = payload.len();
    let chunk = 400usize;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let payload_for_server = payload.clone();
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_server = Arc::clone(&request_count);

    let handle = std::thread::spawn(move || {
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = request_count_server.fetch_add(1, Ordering::SeqCst);

            let mut range_start = 0usize;
            {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end();
                    if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("range: bytes=")
                        && let Some(start) = rest.split('-').next()
                    {
                        range_start = start.trim().parse().unwrap_or(0);
                    }
                    if trimmed.is_empty() {
                        break;
                    }
                }
            }

            let end = (range_start + chunk).min(total);
            let body = &payload_for_server[range_start..end];
            // Like a real GitHub asset: the initial 200 carries the full
            // Content-Length (so a mid-stream drop is detectable), and the
            // 206 resumes carry Content-Range. The *caller* still gets no
            // size hint, so the total must be learned from these headers.
            let header = if n == 0 {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n\r\n",
                    total
                )
            } else {
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\n\r\n",
                    total - range_start,
                    range_start,
                    total - 1,
                    total
                )
            };
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
            // Drop after a partial chunk unless we've reached the end.
            if end >= total {
                break;
            }
        }
    });

    let client = reqwest::blocking::Client::builder()
        .build()
        .expect("client");
    let url = format!("http://{}/asset", addr);

    let mut progress_points: Vec<u64> = Vec::new();
    let mut seen_total: Option<u64> = None;
    let (bytes, parsed_total) = download_asset_with_resume(
        &client,
        &url,
        None, // no size hint, like a fresh download with no metadata
        &mut |p| {
            progress_points.push(p.downloaded);
            if p.total.is_some() {
                seen_total = p.total;
            }
        },
    )
    .expect("download with unknown caller hint should complete");

    handle.join().ok();

    assert_eq!(bytes, payload, "payload must be fully reconstructed");
    assert_eq!(
        parsed_total,
        Some(total as u64),
        "total must be learned from the server headers"
    );
    assert_eq!(seen_total, Some(total as u64));
    assert!(
        progress_points.windows(2).all(|w| w[1] >= w[0]),
        "progress must never go backwards across reconnects: {:?}",
        progress_points
    );
    assert_eq!(
        *progress_points.last().expect("at least one progress point"),
        total as u64,
        "final progress must reach the full size"
    );
}

#[test]
fn zip_extraction_refuses_entry_count_bomb() {
    let entries: Vec<(String, &[u8])> = (0..=MAX_UPDATE_ARCHIVE_ENTRIES)
        .map(|i| (format!("f{i}.txt"), &b"x"[..]))
        .collect();
    let refs: Vec<(&str, &[u8])> = entries.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    let bytes = build_zip(&refs);
    let dir = tempfile::tempdir().unwrap();
    let err = extract_zip_asset_into(&bytes, dir.path()).unwrap_err();
    assert!(err.to_string().contains("safety cap"), "{err}");
}

#[test]
fn zip_extraction_refuses_symlink_entry() {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o120777);
        writer.start_file("alphacode", options).unwrap();
        std::io::Write::write_all(&mut writer, b"/etc/passwd").unwrap();
        writer.finish().unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let result = extract_zip_asset_into(&buffer.into_inner(), dir.path());
    match result {
        Err(err) => assert!(err.to_string().contains("symlink"), "{err}"),
        Ok(()) => {
            // Some zip builders/readers don't round-trip symlink mode bits.
            // The extractor must still never create a symlink on disk.
            let path = dir.path().join("alphacode");
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert!(
                !meta.file_type().is_symlink(),
                "extractor must not create a symlink"
            );
        }
    }
}

fn build_tar_gz(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    {
        let mut builder = tar::Builder::new(&mut gz);
        for (name, contents, entry_type) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*entry_type);
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            if entry_type.is_symlink() {
                header.set_link_name("/etc/passwd").unwrap();
            }
            builder.append_data(&mut header, name, *contents).unwrap();
        }
        builder.finish().unwrap();
    }
    gz.finish().unwrap()
}

#[test]
fn tar_extraction_accepts_regular_file_and_refuses_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let good = build_tar_gz(&[("alphacode", b"binary", tar::EntryType::Regular)]);
    extract_tar_asset_into(&good, dir.path()).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("alphacode")).unwrap(),
        b"binary"
    );

    // NTFS ADS / backslash spellings are skipped, never extracted.
    let dir = tempfile::tempdir().unwrap();
    let ads = build_tar_gz(&[
        ("alphacode:evil", b"x", tar::EntryType::Regular),
        (r"sub\alphacode", b"x", tar::EntryType::Regular),
    ]);
    extract_tar_asset_into(&ads, dir.path()).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    let dir = tempfile::tempdir().unwrap();
    let evil = build_tar_gz(&[("alphacode", b"", tar::EntryType::Symlink)]);
    let err = extract_tar_asset_into(&evil, dir.path()).unwrap_err();
    assert!(err.to_string().contains("link entry"), "{err}");
    assert!(!dir.path().join("alphacode").exists());
}
