//! Doctor depth: environment checks with fix hints.
//!
//! `alphacode doctor` already covers terminal/config/update/session
//! state. This module adds the environment layer users actually break:
//! missing dev tools, absent LSP servers, stale MCP commands, provider
//! credentials (presence only), subscription-login state, disk headroom,
//! and binary signing. Every check carries a concrete fix hint; a check
//! without a next step is just anxiety.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnvCheck {
    pub label: String,
    pub status: CheckStatus,
    pub detail: String,
    pub fix_hint: Option<String>,
}

impl EnvCheck {
    fn ok(label: &str, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            status: CheckStatus::Ok,
            detail: detail.into(),
            fix_hint: None,
        }
    }
    fn warn(label: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            status: CheckStatus::Warn,
            detail: detail.into(),
            fix_hint: Some(fix.into()),
        }
    }
    fn info(label: &str, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            status: CheckStatus::Info,
            detail: detail.into(),
            fix_hint: None,
        }
    }
}

/// Find an executable on PATH (honoring PATHEXT on Windows).
pub fn find_on_path(binary: &str, path_var: Option<&str>) -> Option<PathBuf> {
    let path_var = path_var?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
            .split(';')
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(binary);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        for ext in &extensions {
            let with_ext = dir.join(format!("{binary}{ext}"));
            if is_executable(&with_ext) {
                return Some(with_ext);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

struct ToolSpec {
    binary: &'static str,
    purpose: &'static str,
    required: bool,
    install_hint: &'static str,
}

const DEV_TOOLS: &[ToolSpec] = &[
    ToolSpec {
        binary: "git",
        purpose: "version control, diffs, worktrees",
        required: true,
        install_hint: "install Git from https://git-scm.com/downloads",
    },
    ToolSpec {
        binary: "rg",
        purpose: "fast code search (alphagrep fallback)",
        required: false,
        install_hint: "install ripgrep: cargo install ripgrep / brew install ripgrep / winget install BurntSushi.ripgrep.MSVC",
    },
    ToolSpec {
        binary: "curl",
        purpose: "HTTP probes and installer scripts",
        required: false,
        install_hint: "install curl from your OS package manager",
    },
    ToolSpec {
        binary: "python3",
        purpose: "scripting, data wrangling, some MCP servers",
        required: false,
        install_hint: "install Python 3.11+ from https://www.python.org/downloads",
    },
    ToolSpec {
        binary: "node",
        purpose: "MCP servers and JS tooling",
        required: false,
        install_hint: "install Node.js LTS from https://nodejs.org",
    },
    ToolSpec {
        binary: "cargo",
        purpose: "building AlphaCode from source",
        required: false,
        install_hint: "install Rust via https://rustup.rs (only needed for source builds)",
    },
    ToolSpec {
        binary: "go",
        purpose: "recon toolchain installs",
        required: false,
        install_hint: "install Go from https://go.dev/dl (only needed for bug-bounty recon tools)",
    },
];

const LSP_SERVERS: &[ToolSpec] = &[
    ToolSpec {
        binary: "rust-analyzer",
        purpose: "Rust diagnostics/navigation",
        required: false,
        install_hint: "rustup component add rust-analyzer",
    },
    ToolSpec {
        binary: "typescript-language-server",
        purpose: "TypeScript/JavaScript diagnostics",
        required: false,
        install_hint: "npm install -g typescript-language-server typescript",
    },
    ToolSpec {
        binary: "pyright-langserver",
        purpose: "Python diagnostics",
        required: false,
        install_hint: "npm install -g pyright (or pip install pyright)",
    },
    ToolSpec {
        binary: "gopls",
        purpose: "Go diagnostics/navigation",
        required: false,
        install_hint: "go install golang.org/x/tools/gopls@latest",
    },
    ToolSpec {
        binary: "clangd",
        purpose: "C/C++ diagnostics/navigation",
        required: false,
        install_hint: "install clangd from your OS package manager / LLVM releases",
    },
];

fn tool_checks(specs: &[ToolSpec], label_prefix: &str, path_var: Option<&str>) -> Vec<EnvCheck> {
    specs
        .iter()
        .map(|spec| {
            let label = format!("{label_prefix}: {}", spec.binary);
            match find_on_path(spec.binary, path_var) {
                Some(path) => {
                    EnvCheck::ok(&label, format!("{} ({})", spec.purpose, path.display()))
                }
                None if spec.required => EnvCheck::warn(
                    &label,
                    format!("not found on PATH — needed for {}", spec.purpose),
                    spec.install_hint,
                ),
                None => EnvCheck::info(
                    &label,
                    format!(
                        "not installed (optional: {}). {}",
                        spec.purpose, spec.install_hint
                    ),
                ),
            }
        })
        .collect()
}

/// Provider credential presence. Names only; values never leave the env.
const PROVIDER_ENV_KEYS: &[(&str, &str)] = &[
    ("ANTHROPIC_API_KEY", "Anthropic"),
    ("OPENAI_API_KEY", "OpenAI"),
    ("GEMINI_API_KEY", "Google Gemini"),
    ("GOOGLE_API_KEY", "Google"),
    ("OPENROUTER_API_KEY", "OpenRouter"),
    ("GROQ_API_KEY", "Groq"),
    ("MISTRAL_API_KEY", "Mistral"),
    ("DEEPSEEK_API_KEY", "DeepSeek"),
    ("XAI_API_KEY", "xAI"),
    ("TOGETHER_API_KEY", "Together"),
    ("FIREWORKS_API_KEY", "Fireworks"),
    ("CEREBRAS_API_KEY", "Cerebras"),
    ("AWS_ACCESS_KEY_ID", "AWS Bedrock"),
    ("AZURE_OPENAI_API_KEY", "Azure OpenAI"),
    ("GITHUB_TOKEN", "GitHub"),
];

pub fn provider_env_checks(env_present: impl Fn(&str) -> bool) -> Vec<EnvCheck> {
    let configured: Vec<&str> = PROVIDER_ENV_KEYS
        .iter()
        .filter(|(key, _)| env_present(key))
        .map(|(_, name)| *name)
        .collect();
    if configured.is_empty() {
        vec![EnvCheck::warn(
            "provider credentials",
            "no provider API keys found in the environment",
            "run `alphacode login` to connect a provider, or set a provider API key env var",
        )]
    } else {
        vec![EnvCheck::ok(
            "provider credentials",
            format!("configured: {}", configured.join(", ")),
        )]
    }
}

/// Subscription-login state, detected by credential-file *existence* only.
/// File contents are never read here.
pub fn subscription_login_checks(home: &Path) -> Vec<EnvCheck> {
    let candidates: [(&str, PathBuf, &str); 4] = [
        (
            "subscription login: AlphaCode",
            home.join(".alphacode").join("auth.json"),
            "alphacode login",
        ),
        (
            "subscription login: MCP config",
            home.join(".alphacode").join("mcp.json"),
            "alphacode doctor (mcp config row)",
        ),
        (
            "subscription login: GitHub CLI",
            home.join(".config").join("gh").join("hosts.yml"),
            "gh auth login",
        ),
        (
            "subscription login: AWS",
            home.join(".aws").join("credentials"),
            "aws configure",
        ),
    ];
    candidates
        .into_iter()
        .map(|(label, path, fix)| {
            if path.is_file() {
                EnvCheck::ok(label, format!("present ({})", path.display()))
            } else {
                EnvCheck::info(
                    label,
                    format!("not present; connect with `{fix}` if you use it"),
                )
            }
        })
        .collect()
}

/// Free disk space for the filesystem holding `path`, via statvfs on Unix.
/// Returns None where unsupported (Windows) rather than guessing.
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs with a valid NUL-terminated path and a zeroed
        // out-struct; the call only writes into `stat`.
        unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c_path.as_ptr(), &mut stat) != 0 {
                return None;
            }
            // Field widths differ by platform (Apple: f_bavail is
            // c_uint, f_frsize is c_ulong; Linux: both u64), so widen
            // through Into instead of multiplying the raw fields.
            let bavail: u64 = stat.f_bavail.into();
            let frsize: u64 = stat.f_frsize.into();
            Some(bavail.saturating_mul(frsize))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

pub fn disk_check(home: &Path) -> EnvCheck {
    match free_disk_bytes(home) {
        Some(bytes) => {
            let gib = bytes as f64 / 1_073_741_824.0;
            if bytes < 1_073_741_824 {
                EnvCheck::warn(
                    "disk space",
                    format!("{gib:.1} GiB free where AlphaCode stores sessions"),
                    "free disk space; session journals and catalogs need headroom",
                )
            } else {
                EnvCheck::ok("disk space", format!("{gib:.1} GiB free"))
            }
        }
        None => EnvCheck::info("disk space", "not measurable on this platform"),
    }
}

/// Binary signing state. AlphaCode releases are unsigned today, which is
/// why some AV products flag them; doctor states that plainly with the
/// verification path instead of letting users discover it via a quarantine.
pub fn signing_check(exe: Option<&Path>) -> EnvCheck {
    let Some(exe) = exe else {
        return EnvCheck::info("binary signing", "current executable path unknown");
    };
    #[cfg(target_os = "macos")]
    {
        let _ = exe;
        EnvCheck::info(
            "binary signing",
            "verify with `codesign -dv $(which alphacode)`; unsigned builds may need \
             System Settings > Privacy & Security approval on first launch",
        )
    }
    #[cfg(windows)]
    {
        let _ = exe;
        EnvCheck::info(
            "binary signing",
            "unsigned builds can trigger SmartScreen/AV heuristics; verify the release \
             checksum from the GitHub release page before allowing it",
        )
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        EnvCheck::info(
            "binary signing",
            format!(
                "{} (verify release checksums from the GitHub release page)",
                exe.display()
            ),
        )
    }
}

/// MCP config sanity beyond stale paths: enabled server count and
/// duplicate names. Takes parsed (name, command, enabled) triples so the
/// caller owns config loading.
pub fn mcp_checks(servers: &[(String, String, bool)]) -> Vec<EnvCheck> {
    if servers.is_empty() {
        return vec![EnvCheck::info(
            "mcp servers",
            "none configured (~/.alphacode/mcp.json)",
        )];
    }
    let enabled = servers.iter().filter(|(_, _, e)| *e).count();
    let mut seen = std::collections::HashSet::new();
    let duplicates: Vec<&str> = servers
        .iter()
        .filter(|(name, _, _)| !seen.insert(name.as_str()))
        .map(|(name, _, _)| name.as_str())
        .collect();
    let mut checks = vec![EnvCheck::ok(
        "mcp servers",
        format!("{enabled} enabled of {} configured", servers.len()),
    )];
    if !duplicates.is_empty() {
        checks.push(EnvCheck::warn(
            "mcp servers",
            format!("duplicate server name(s): {}", duplicates.join(", ")),
            "rename duplicates in ~/.alphacode/mcp.json; later entries shadow earlier ones",
        ));
    }
    checks
}

/// Full environment sweep. `home` is the user home; `alphacode_home` is
/// where sessions/catalog live (disk check target).
pub fn collect_env_checks(home: &Path, alphacode_home: &Path) -> Vec<EnvCheck> {
    let path_var = std::env::var("PATH").ok();
    let mut checks = Vec::new();
    checks.extend(tool_checks(DEV_TOOLS, "tool", path_var.as_deref()));
    checks.extend(tool_checks(LSP_SERVERS, "lsp", path_var.as_deref()));
    checks.extend(provider_env_checks(|key| {
        std::env::var_os(key).is_some_and(|v| !v.is_empty())
    }));
    checks.extend(subscription_login_checks(home));
    checks.push(disk_check(alphacode_home));
    checks.push(signing_check(std::env::current_exe().ok().as_deref()));
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_on_path_locates_executables() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("faketool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_var = dir.path().to_string_lossy().to_string();
        assert_eq!(find_on_path("faketool", Some(&path_var)), Some(tool));
        assert_eq!(find_on_path("missing-tool-xyz", Some(&path_var)), None);
        assert_eq!(find_on_path("faketool", None), None);
    }

    #[test]
    fn provider_checks_report_presence_only() {
        let checks = provider_env_checks(|key| key == "ANTHROPIC_API_KEY");
        assert_eq!(checks[0].status, CheckStatus::Ok);
        assert!(checks[0].detail.contains("Anthropic"));
        let none = provider_env_checks(|_| false);
        assert_eq!(none[0].status, CheckStatus::Warn);
        assert!(none[0].fix_hint.is_some());
    }

    #[test]
    fn subscription_checks_use_existence_only() {
        let dir = tempfile::tempdir().unwrap();
        let checks = subscription_login_checks(dir.path());
        assert!(checks.iter().all(|c| c.status == CheckStatus::Info));
        std::fs::create_dir_all(dir.path().join(".alphacode")).unwrap();
        std::fs::write(dir.path().join(".alphacode/auth.json"), "{}").unwrap();
        let checks = subscription_login_checks(dir.path());
        assert_eq!(checks[0].status, CheckStatus::Ok);
    }

    #[test]
    fn mcp_checks_flag_duplicates() {
        let servers = vec![
            ("a".to_string(), "npx".to_string(), true),
            ("a".to_string(), "npx".to_string(), true),
        ];
        let checks = mcp_checks(&servers);
        assert!(checks.iter().any(|c| c.status == CheckStatus::Warn));
        assert_eq!(mcp_checks(&[])[0].status, CheckStatus::Info);
    }

    #[test]
    fn every_warn_carries_a_fix_hint() {
        let dir = tempfile::tempdir().unwrap();
        for check in collect_env_checks(dir.path(), dir.path()) {
            if check.status == CheckStatus::Warn {
                assert!(
                    check.fix_hint.is_some(),
                    "{} warns without a fix",
                    check.label
                );
            }
        }
    }
}
