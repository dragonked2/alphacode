//! Bug-bounty tools doctor — probe `$PATH` for every external binary the
//! bundled `/bugbounty` skill references, and emit a structured report
//! that the user can act on.
//!
//! # Why this exists
//!
//! `/bugbounty` is a 16-subskill workflow that chains tools like
//! `subfinder` -> `httpx` -> `katana` -> `nuclei`. None of these ship with
//! Alphacode — they're external Go / Python / native binaries the
//! operator installs themselves. A user running `/bugbounty hunt-sqli`
//! on a fresh install will hit a wall on the first pipeline step.
//!
//! `/bugbounty doctor` is the read-only first step: it reports present and
//! missing tools with install guidance. When a known Go tool is invoked and is
//! missing, the tool runner attempts to set up Go and install that tool before
//! retrying it.
//!
//! # Public API
//!
//! ```ignore
//! use crate::alphacode_app_core::bugbounty_doctor;
//! let report = bugbounty_doctor::probe();
//! let md = bugbounty_doctor::render_markdown(&report);
//! app.push_display_message(DisplayMessage::system(md));
//! ```
//!
//! # Adding a new tool to the probe list
//!
//! Add a [`ToolSpec`] entry to [`TOOL_SPECS`]. The probe is automatic.
//! Tests in this file cover "every spec has a binary name and an
//! install hint".

/// The toolchain probed by the doctor. As of v1.0.7 these are the
/// binaries referenced across the 16 subskills of the bundled
/// `/bugbounty` skill. Add a new entry here whenever a subskill
/// documents a tool that is not already on this list.
pub const TOOL_SPECS: &[ToolSpec] = &[
    // Projectdiscovery Go-toolkit (the canonical pipeline)
    ToolSpec {
        binary: "subfinder",
        purpose: "Passive subdomain enumeration",
        install: "go: go install -v github.com/projectdiscovery/subfinder/v2/cmd/subfinder@v2.17.0",
    },
    ToolSpec {
        binary: "httpx",
        purpose: "HTTP probe + tech fingerprint",
        install: "go: go install -v github.com/projectdiscovery/httpx/cmd/httpx@v1.12.0",
    },
    ToolSpec {
        binary: "nuclei",
        purpose: "Template-driven vuln scanner",
        install: "go: go install -v github.com/projectdiscovery/nuclei/v3/cmd/nuclei@v3.11.1",
    },
    ToolSpec {
        binary: "katana",
        purpose: "Next-gen web crawler",
        install: "go: go install -v github.com/projectdiscovery/katana/cmd/katana@v1.8.0",
    },
    ToolSpec {
        binary: "naabu",
        purpose: "Fast port scanner",
        install: "go: go install -v github.com/projectdiscovery/naabu/v2/cmd/naabu@v2.7.0",
    },
    ToolSpec {
        binary: "dnsx",
        purpose: "DNS toolkit",
        install: "go: go install -v github.com/projectdiscovery/dnsx/cmd/dnsx@v1.3.1",
    },
    // Alternative recon sources
    ToolSpec {
        binary: "amass",
        purpose: "In-depth subdomain enum (OWASP)",
        install: "go: go install -v github.com/owasp-amass/amass/v4/...@master",
    },
    ToolSpec {
        binary: "assetfinder",
        purpose: "Find related domains",
        install: "go: go install -v github.com/tomnomnom/assetfinder@v0.1.1",
    },
    ToolSpec {
        binary: "gau",
        purpose: "Get All URLs (Wayback, Common Crawl, OTX)",
        install: "go: go install -v github.com/lc/gau/v2/cmd/gau@v2.2.4",
    },
    ToolSpec {
        binary: "waybackurls",
        purpose: "Pull URLs from Wayback Machine",
        install: "go: go install -v github.com/tomnomnom/waybackurls@v0.1.0",
    },
    // Pipeline plumbing
    ToolSpec {
        binary: "anew",
        purpose: "Append-only deduplication",
        install: "go: go install -v github.com/tomnomnom/anew@v0.1.1",
    },
    ToolSpec {
        binary: "jq",
        purpose: "JSON stream processor",
        install: "apt: apt install -y jq   | brew: brew install jq   | winget: winget install jqlang.jq",
    },
    // Active probing
    ToolSpec {
        binary: "ffuf",
        purpose: "Fast web fuzzer",
        install: "go: go install -v github.com/ffuf/ffuf/v2@v2.3.0",
    },
    ToolSpec {
        binary: "dirb",
        purpose: "Web content scanner (legacy)",
        install: "apt: apt install -y dirb   | brew: brew install dirb",
    },
    ToolSpec {
        binary: "gobuster",
        purpose: "Directory/DNS/VHost brute-forcer",
        install: "go: go install -v github.com/OJ/gobuster/v3@v3.8.2",
    },
    ToolSpec {
        binary: "sqlmap",
        purpose: "Automatic SQL injection & takeover",
        install: "apt: apt install -y sqlmap   | brew: brew install sqlmap   | pipx: pipx install sqlmap",
    },
    ToolSpec {
        binary: "nmap",
        purpose: "Network mapper",
        install: "apt: apt install -y nmap   | brew: brew install nmap   | winget: winget install Insecure.Nmap",
    },
    ToolSpec {
        binary: "nikto",
        purpose: "Web server scanner",
        install: "apt: apt install -y nikto   | brew: brew install nikto",
    },
    // Generic
    ToolSpec {
        binary: "rg",
        purpose: "ripgrep — fast search backend for alphagrep",
        install: "winget: winget install BurntSushi.ripgrep.MSVC   | brew: brew install ripgrep   | apt: apt-get install -y ripgrep",
    },
    ToolSpec {
        binary: "curl",
        purpose: "HTTP client (almost always preinstalled)",
        install: "preinstalled: on macOS / most Linux; or apt: apt install -y curl",
    },
    ToolSpec {
        binary: "wget",
        purpose: "HTTP downloader",
        install: "apt: apt install -y wget   | brew: brew install wget   | winget: winget install JernejSimoncic.Wget",
    },
    // Additional recon tools
    ToolSpec {
        binary: "unfurl",
        purpose: "URL parsing and normalization",
        install: "go: go install -v github.com/tomnomnom/unfurl@v0.4.3",
    },
    ToolSpec {
        binary: "meg",
        purpose: "URL extraction at scale",
        install: "go: go install -v github.com/tomnomnom/meg@v0.3.0",
    },
    ToolSpec {
        binary: "gf",
        purpose: "Grep patterns for vulnerability discovery",
        install: "go: go install -v github.com/tomnomnom/gf@v0.0.0-20200618134122-dcd4c361f9f5",
    },
    ToolSpec {
        binary: "feroxbuster",
        purpose: "Fast content discovery",
        install: "go: go install -v github.com/epi052/feroxbuster@v2.13.1+incompatible",
    },
    ToolSpec {
        binary: "hakrawler",
        purpose: "Web crawler with JavaScript parsing",
        install: "go: go install -v github.com/hakluke/hakrawler@v0.0.0-20260805040537-52a16fe61bd1",
    },
    ToolSpec {
        binary: "gospider",
        purpose: "Fast web spider",
        install: "go: go install -v github.com/jaeles-project/gospider@v1.1.6",
    },
    ToolSpec {
        binary: "dalfox",
        purpose: "XSS scanner and payload generator",
        install: "go: go install -v github.com/hahwul/dalfox/v2@v2.13.1",
    },
    ToolSpec {
        binary: "kxss",
        purpose: "XSS reflection finder",
        install: "go: go install -v github.com/Emoe/kxss@v0.0.0-20260531193025-acb2dc76e840",
    },
    ToolSpec {
        binary: "corsy",
        purpose: "CORS misconfiguration scanner",
        install: "go: go install -v github.com/s0md3v/Corsy@v0.0.0-20211120050549-2985ae24da52",
    },
    ToolSpec {
        binary: "crlfuzz",
        purpose: "CRLF injection scanner",
        install: "go: go install -v github.com/dwisiswant0/crlfuzz/cmd/crlfuzz@v1.4.1",
    },
    ToolSpec {
        binary: "cariddi",
        purpose: "Web crawler and scanner",
        install: "go: go install -v github.com/edoardottt/cariddi/cmd/cariddi@v1.4.6",
    },
    ToolSpec {
        binary: "httprobe",
        purpose: "Probe live hosts",
        install: "go: go install -v github.com/tomnomnom/httprobe@v0.1.2",
    },
    ToolSpec {
        binary: "qsreplace",
        purpose: "Query string parameter replacer",
        install: "go: go install -v github.com/tomnomnom/qsreplace@v0.0.3",
    },
];

/// A tool we know about: its binary name, what it does, and how to
/// install it on the user's platform. The doctor uses the install hint to
/// tell the user *what* to run, not to run it.
#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub binary: &'static str,
    pub purpose: &'static str,
    /// Free-form install instructions. Format: `family: command`. The
    /// `family` is one of `apt`, `brew`, `go`, `pipx`, `winget`,
    /// `scoop`, `preinstalled`. The doctor picks the first one that
    /// matches the user's detected platform when rendering per-tool
    /// instructions.
    pub install: &'static str,
}

/// A probe result for one tool.
#[derive(Debug, Clone)]
pub struct ToolReport {
    pub binary: String,
    pub purpose: String,
    pub install_hint: String,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// The binary resolved on `$PATH` (or in the Go bin directory).
    Present { path: String },
    /// The binary did not resolve. The install_hint will guide the user.
    Missing,
}

/// Run the probe against the current `$PATH`. Read-only; does not
/// execute the tool itself, only resolves its name on `$PATH`.
pub fn probe() -> Vec<ToolReport> {
    TOOL_SPECS
        .iter()
        .map(|spec| ToolReport {
            binary: spec.binary.to_string(),
            purpose: spec.purpose.to_string(),
            install_hint: spec.install.to_string(),
            status: which(spec.binary),
        })
        .collect()
}

/// Resolve `binary` on `$PATH` directly, without a `which`/`where`
/// subprocess per tool (36 untimed subprocesses per doctor run, each a
/// chance to hang on a wedged PATH entry). The manual walk is also the
/// safer semantics: relative PATH entries and the current directory are
/// never consulted, so a `./nuclei` dropped in the cwd is not reported
/// as an installed tool. Falls back to the Go bin directory, where
/// `go install` writes tools that are frequently not on PATH yet.
pub fn which(binary: &str) -> ToolStatus {
    // The recon runner prefers Go's binary over PATH for this colliding name.
    // Report that same executable rather than Python's unrelated httpx CLI.
    if binary == "httpx" {
        let resolved = super::tool::recon_common::resolve_program(binary);
        if resolved != binary && std::path::Path::new(&resolved).is_file() {
            return ToolStatus::Present { path: resolved };
        }
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path_var).collect();
    if let Some(path) = find_in_dirs(binary, &dirs) {
        return ToolStatus::Present { path };
    }
    // `go install` writes to ~/go/bin, which is not on PATH by default on
    // Windows (and frequently not on Linux/macOS). Without this, a perfectly
    // successful install is reported as still missing, and the installer's own
    // post-install verification fails forever.
    if let Some(go_bin) = super::bugbounty_install::go_bin_dir()
        && let Some(path) = find_in_dirs(binary, &[go_bin])
    {
        return ToolStatus::Present { path };
    }
    ToolStatus::Missing
}

/// First executable `binary` in `dirs`, in order. Relative directories
/// are skipped (they resolve against the cwd — the classic hijack), and
/// on Windows every `PATHEXT` extension is tried so `.cmd`/`.bat` shims
/// are not reported as missing.
fn find_in_dirs(binary: &str, dirs: &[std::path::PathBuf]) -> Option<String> {
    for dir in dirs {
        if dir.as_os_str().is_empty() || dir.is_relative() {
            continue;
        }
        let candidate = dir.join(binary);
        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate.to_string_lossy().into_owned());
        }
        if cfg!(windows) {
            for ext in pathexts() {
                let with_ext = candidate.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

/// Extensions to try on Windows, defaulting to `.exe` when PATHEXT is unset.
fn pathexts() -> Vec<&'static str> {
    const DEFAULT: &[&str] = &["exe"];
    match std::env::var("PATHEXT") {
        Ok(v) if !v.trim().is_empty() => {
            let exts: Vec<&'static str> = v
                .split(';')
                .filter_map(|e| {
                    let e = e.trim().trim_start_matches('.').to_ascii_lowercase();
                    // PATHEXT is a handful of short, process-stable strings,
                    // so interning them once is a bounded leak and avoids
                    // re-deriving the list on every lookup.
                    if e.is_empty() {
                        None
                    } else {
                        Some(&*Box::leak(e.into_boxed_str()))
                    }
                })
                .collect();
            if exts.is_empty() {
                DEFAULT.to_vec()
            } else {
                exts
            }
        }
        _ => DEFAULT.to_vec(),
    }
}

/// A file is only usable as a tool if it is a real, executable regular file.
///
/// `Path::is_file` follows symlinks and, on Unix, is true for *any* regular
/// file — including a non-executable text file left behind by a failed
/// install. Reporting that as "present" makes the recon tool fail later at
/// exec time with a confusing `EACCES`, so check the execute bit.
fn is_executable(path: &std::path::Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        // Windows has no execute bit; extension is the only signal, and the
        // caller already filtered on it.
        true
    }
}

/// Render the probe as a single markdown string ready to drop into a
/// `DisplayMessage`. Categorizes present vs missing, lists each tool
/// with its install hint when missing.
pub fn render_markdown(report: &[ToolReport]) -> String {
    let mut md = String::new();
    let present: Vec<&ToolReport> = report
        .iter()
        .filter(|r| matches!(r.status, ToolStatus::Present { .. }))
        .collect();
    let missing: Vec<&ToolReport> = report
        .iter()
        .filter(|r| matches!(r.status, ToolStatus::Missing))
        .collect();

    md.push_str(&format!(
        "## Bug-bounty tool doctor\n\n{} present, {} missing.\n\n",
        present.len(),
        missing.len()
    ));

    if !missing.is_empty() {
        md.push_str("### Missing tools\n\n");
        for r in &missing {
            md.push_str(&format!(
                "- **{}** — {} — install: `{}`\n",
                r.binary, r.purpose, r.install_hint
            ));
        }
        md.push('\n');
    }

    if !present.is_empty() {
        md.push_str("### Present tools\n\n");
        for r in &present {
            if let ToolStatus::Present { path } = &r.status {
                md.push_str(&format!("- **{}** — `{}`\n", r.binary, path));
            }
        }
    }

    md.push_str(
        "\nThis command does not install anything. Install missing tools with the bundled script:\n\
         `bash scripts/install_bugbounty_tools.sh all` (or `go` / `apt` / `pip` / `nuclei` / `wordlists`).\n\
         Verify afterwards: `bash scripts/install_bugbounty_tools.sh --verify`.\n\
         Or copy an individual install hint above and run it in your shell.",
    );

    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spec_has_a_binary_and_hint() {
        for spec in TOOL_SPECS {
            assert!(
                !spec.binary.trim().is_empty(),
                "tool spec has empty binary name"
            );
            assert!(
                !spec.purpose.trim().is_empty(),
                "{}: purpose is empty",
                spec.binary
            );
            assert!(
                !spec.install.trim().is_empty(),
                "{}: install hint is empty",
                spec.binary
            );
            // Install hint must start with a known family tag followed by `:`.
            // The format is `<family>: <command>` (with optional ` <alt>`s
            // chained via `|`). The tag itself is the substring before the
            // first colon, trimmed.
            let first_word = spec.install.split(':').next().unwrap_or("").trim();
            assert!(
                matches!(
                    first_word,
                    "go" | "apt" | "brew" | "winget" | "scoop" | "pipx" | "preinstalled"
                ),
                "{}: install hint must start with a family tag (got {:?})",
                spec.binary,
                first_word
            );
        }
    }

    #[test]
    fn no_duplicate_binary_names() {
        let mut seen = std::collections::HashSet::new();
        for spec in TOOL_SPECS {
            assert!(
                seen.insert(spec.binary),
                "duplicate binary in TOOL_SPECS: {:?}",
                spec.binary
            );
        }
    }

    #[test]
    fn probe_returns_a_report_for_every_spec() {
        let report = probe();
        assert_eq!(report.len(), TOOL_SPECS.len());
        for (i, spec) in TOOL_SPECS.iter().enumerate() {
            assert_eq!(report[i].binary, spec.binary);
        }
    }

    #[test]
    fn render_markdown_groups_present_and_missing() {
        let report = vec![
            ToolReport {
                binary: "a".into(),
                purpose: "first".into(),
                install_hint: "go: install".into(),
                status: ToolStatus::Present {
                    path: "/usr/bin/a".into(),
                },
            },
            ToolReport {
                binary: "b".into(),
                purpose: "second".into(),
                install_hint: "apt: install".into(),
                status: ToolStatus::Missing,
            },
        ];
        let md = render_markdown(&report);
        assert!(md.contains("Bug-bounty tool doctor"));
        assert!(md.contains("1 present, 1 missing"));
        assert!(md.contains("Missing tools"));
        assert!(md.contains("**b**"));
        assert!(md.contains("Present tools"));
        assert!(md.contains("**a**"));
        assert!(md.contains("/usr/bin/a"));
    }

    #[test]
    fn render_markdown_does_not_install_anything() {
        // The doctor is a probe, not an installer. The render must
        // include a clear "this does not install anything" notice so a
        // user running `/bugbounty doctor` is never surprised by side
        // effects.
        let md = render_markdown(&[]);
        assert!(
            md.contains("does not install anything"),
            "doctor render must disclaim installation; got: {md:?}"
        );
    }

    #[test]
    fn find_in_dirs_resolves_in_order_and_skips_relative_dirs() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for dir in [first.path(), second.path()] {
            let tool = dir.join("faketool");
            std::fs::write(&tool, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let dirs = vec![
            std::path::PathBuf::from("relative/bin"),
            first.path().to_path_buf(),
            second.path().to_path_buf(),
        ];
        let found = find_in_dirs("faketool", &dirs).expect("tool resolves");
        assert!(
            found.starts_with(&*first.path().to_string_lossy()),
            "first PATH entry wins: {found}"
        );
        assert_eq!(find_in_dirs("no-such-tool-xyz", &dirs), None);
        // A relative entry alone never resolves, even if it exists
        // relative to the cwd.
        assert_eq!(
            find_in_dirs("faketool", &[std::path::PathBuf::from("relative/bin")]),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_in_dirs_skips_non_executable_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("faketool");
        std::fs::write(&tool, "not a binary").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_in_dirs("faketool", &[dir.path().to_path_buf()]), None);
    }

    #[test]
    fn tool_status_distinguishes_present_and_missing() {
        assert_ne!(
            ToolStatus::Present { path: "x".into() },
            ToolStatus::Missing
        );
    }
}
