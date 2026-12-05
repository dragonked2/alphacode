//! `alphacode report-bug` — the in-product bug-report path (R-7).
//!
//! Bundles version, platform, and the tail of the local log files into
//! a single shareable text file. Every byte passes through the
//! `secret_management` redaction engine (SessionExport scope — the
//! bundle is an export) before it is written — redaction is
//! mandatory, not opt-in — and the report states how many secrets
//! were redacted so the user can see the protection worked.

use anyhow::{Context, Result};

/// How many log files to include (most recent first by file name,
/// which is date-ordered).
const MAX_LOG_FILES: usize = 3;
/// Tail bytes kept per log file, so a bundle stays shareable.
const MAX_LOG_BYTES_PER_FILE: usize = 256 * 1024;

/// Assemble the bundle text from already-collected log excerpts and
/// redact it. Pure and testable: returns the final text plus the
/// number of secrets the engine redacted.
pub fn build_bug_report(log_files: &[(String, String)]) -> (String, usize) {
    let mut raw = String::new();
    raw.push_str("# AlphaCode bug report\n\n");
    raw.push_str(&format!(
        "- version: {}\n",
        crate::alphacode_build_meta::version()
    ));
    raw.push_str(&format!(
        "- platform: {} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    raw.push_str(&format!(
        "- generated: {}\n",
        chrono::Local::now().to_rfc3339()
    ));
    raw.push_str(
        "\nLog excerpts are redacted with the secret_management engine before bundling.\n",
    );
    if log_files.is_empty() {
        raw.push_str("\n(no log files found)\n");
    }
    for (name, excerpt) in log_files {
        raw.push_str(&format!("\n## {name} (tail)\n\n```\n{excerpt}\n```\n"));
    }
    let result = crate::alphacode_app_core::secret_management::global_redaction_engine().redact(
        &raw,
        crate::alphacode_app_core::secret_management::RedactionContext {
            scope: crate::alphacode_app_core::secret_management::RedactionScope::SessionExport,
            ..Default::default()
        },
    );
    (result.redacted, result.count)
}

fn tail_bytes(content: &str, max_bytes: usize) -> String {
    if content.len() <= max_bytes {
        return content.to_string();
    }
    let mut start = content.len() - max_bytes;
    while start < content.len() && !content.is_char_boundary(start) {
        start += 1;
    }
    content[start..].to_string()
}

fn collect_log_excerpts() -> Vec<(String, String)> {
    let Ok(dir) = crate::alphacode_storage::logs_dir() else {
        return Vec::new();
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.starts_with("alphacode-") && name.ends_with(".log")
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
        .iter()
        .rev()
        .take(MAX_LOG_FILES)
        .filter_map(|path| {
            let content = std::fs::read_to_string(path).ok()?;
            let name = path.file_name()?.to_str()?.to_string();
            Some((name, tail_bytes(&content, MAX_LOG_BYTES_PER_FILE)))
        })
        .collect()
}

pub fn run_report_bug(output: Option<String>) -> Result<()> {
    let excerpts = collect_log_excerpts();
    let (report, redacted_count) = build_bug_report(&excerpts);
    let path = match output {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            crate::alphacode_storage::alphacode_dir()?.join(format!("bug-report-{stamp}.md"))
        }
    };
    std::fs::write(&path, &report)
        .with_context(|| format!("failed to write bug report to {}", path.display()))?;
    println!("Bug report written to {}", path.display());
    println!(
        "Redaction: {} secret(s) removed by the secret_management engine before bundling.",
        redacted_count
    );
    println!("Review the file before sharing it.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_passes_the_secret_scan() {
        // R-7 acceptance: a bundle built from a seeded session must not
        // contain the seeded secrets.
        let seeded = vec![(
            "alphacode-2026-01-01.log".to_string(),
            "starting up\nAuthorization: Bearer sk-ant-oat01-FAKESEEDEDKEY0123456789abcdef\nlistening".to_string(),
        )];
        let (report, count) = build_bug_report(&seeded);
        assert!(
            !report.contains("sk-ant-oat01-FAKESEEDEDKEY"),
            "seeded key material must not survive the bundle"
        );
        assert!(count >= 1, "the engine must report the redaction");
        assert!(report.contains("version:"));
        assert!(report.contains("platform:"));
        assert!(report.contains("listening"), "ordinary log lines survive");
    }

    #[test]
    fn tail_bytes_keeps_the_end_on_a_char_boundary() {
        let content = format!("{}ééé", "a".repeat(64));
        let tail = tail_bytes(&content, 5);
        assert!(tail.ends_with("éé"));
        assert!(std::str::from_utf8(tail.as_bytes()).is_ok());
        assert_eq!(tail_bytes("short", 100), "short");
    }
}
