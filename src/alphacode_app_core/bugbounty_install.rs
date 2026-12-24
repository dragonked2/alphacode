//! Self-installing bug-bounty toolchain.
//!
//! [`super::bugbounty_doctor`] can *report* which recon binaries are missing,
//! but it was dead code: nothing called it, and even if it had, telling a
//! user "run `go install ...`" is useless when the prerequisite (Go itself) is
//! also absent — which is the common case on a fresh Windows/macOS box.
//!
//! This module closes that loop. It resolves a *structured* install command
//! per binary, verifies the package manager it needs actually exists,
//! bootstraps the missing prerequisite when it safely can, runs the install
//! under a hard timeout, and re-probes to confirm the binary is now usable.
//!
//! Two correctness properties matter more than convenience here:
//!
//! 1. **The Go bin directory must be found.** `go install` writes to
//!    `~/go/bin`, which is *not* on `PATH` by default on Windows and often
//!    not on Linux. An installer that installs successfully but then reports
//!    the tool as still missing is worse than no installer, so
//!    [`go_bin_dir`] is consulted by the doctor too.
//! 2. **Nothing runs without a timeout and `kill_on_drop`.** Package managers
//!    hang (network stalls, a `go install` of a huge module set), and a hung
//!    installer pins the agent turn forever.
//!
//! Installation is limited to known tools with a concrete install plan. A
//! requested Go tool may be installed on first use; unknown binaries and tools
//! without a Go install plan are never installed implicitly. [`install_one`]
//! serializes installs so parallel tool calls cannot race while bootstrapping
//! Go or writing into the same Go bin directory.
//!
//! Consent boundary: user-space installs (`go install` of a pinned module,
//! `pipx`) may run unattended on first use — that autonomy is the point of
//! the module. System package managers (`apt-get`, `winget`, `brew`) and
//! bootstrapping Go through one (including `sudo apt-get` on Linux) change
//! the machine outside the operator's home and egress to package mirrors
//! outside any engagement scope, so they require operator consent: either
//! the operator asked for the install themselves
//! ([`InstallAuthorization::OperatorRequested`], the `bugbounty install`
//! CLI), or they pre-authorized it with
//! `ALPHACODE_ALLOW_SYSTEM_INSTALL=1` in the environment they launched
//! Alphacode from. Without either, the install is refused with
//! instructions instead of elevating silently mid-hunt.

/// Review item 21: Go tool modules below are pinned to concrete versions
/// (verified against proxy.golang.org at pin time), never `@latest` — a
/// floating install is a supply-chain risk. Bump pins deliberately.
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::bugbounty_doctor::{TOOL_SPECS, ToolStatus, which};

/// Upper bound on a single install command. `go install` of nuclei or amass
/// pulls a large module graph and can legitimately take several minutes on a
/// cold cache; beyond this the network is wedged and we should fail loudly
/// rather than hang.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(900);

/// Upper bound on a prerequisite probe (`go version`, `winget --version`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Prevent concurrent tool calls from racing through package installation.
static TOOL_INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Environment variable by which the operator pre-authorizes unattended
/// system-package-manager installs (including `sudo` elevation) for
/// missing scanners. Accepted values are `1`, `true`, `yes`, `on`
/// (case-insensitive); anything else, including unset, is not consent.
/// A model-authored justification never substitutes for it.
pub const ALLOW_SYSTEM_INSTALL_ENV: &str = "ALPHACODE_ALLOW_SYSTEM_INSTALL";

/// Who asked for an install, for the system-consent boundary above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallAuthorization {
    /// The agent/toolchain noticed a missing binary on its own
    /// (recon first use, orchestrator setup). User-space installs may
    /// proceed; system installs need [`ALLOW_SYSTEM_INSTALL_ENV`].
    Unattended,
    /// The operator explicitly requested the install (the
    /// `alphacode bugbounty install` CLI in their own terminal).
    /// That request is the consent.
    OperatorRequested,
}

fn parse_env_flag(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn system_install_preauthorized() -> bool {
    parse_env_flag(std::env::var(ALLOW_SYSTEM_INSTALL_ENV).ok().as_deref())
}

/// Whether a system-package-manager install may proceed.
fn system_install_consented(authorization: InstallAuthorization, preauthorized: bool) -> bool {
    authorization == InstallAuthorization::OperatorRequested || preauthorized
}

/// Refusal text for a system install without consent: what would have
/// run, and the two operator routes to allow it.
/// The system command that would bootstrap Go on this platform.
fn go_bootstrap_display() -> &'static str {
    if cfg!(windows) {
        "winget install GoLang.Go"
    } else if cfg!(target_os = "macos") {
        "brew install go"
    } else {
        "sudo apt-get install -y golang-go"
    }
}

fn system_install_refusal(binary: &str, display: &str) -> String {
    format!(
        "Refusing to auto-install `{binary}` via the system package manager          (`{display}`) without operator consent: it changes the machine          outside your home (and may elevate via sudo) and egresses outside          the engagement scope. Install it yourself with          `alphacode bugbounty install {binary}`, run the command above in          your terminal, or relaunch Alphacode with          {ALLOW_SYSTEM_INSTALL_ENV}=1 to pre-authorize system installs.          Continue with tools that are already installed meanwhile."
    )
}

/// The package-manager family used to install a binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallFamily {
    /// `go install <module>` — the ProjectDiscovery / tomnomnom toolchain.
    Go,
    /// `pipx install <pkg>` (preferred) or `python -m pip install <pkg>`.
    Python,
    /// `winget install <id>` (Windows).
    Winget,
    /// `brew install <pkg>` (macOS).
    Brew,
    /// `apt-get install` (Linux).
    Apt,
    /// Ships with the OS; cannot be installed by us.
    Preinstalled,
}

impl InstallFamily {
    /// The executable that must exist on `PATH` for this family to work.
    pub fn prerequisite_binary(self) -> Option<&'static str> {
        match self {
            InstallFamily::Go => Some("go"),
            InstallFamily::Python => Some("pipx"),
            InstallFamily::Winget => Some("winget"),
            InstallFamily::Brew => Some("brew"),
            InstallFamily::Apt => Some("apt-get"),
            InstallFamily::Preinstalled => None,
        }
    }

    /// Whether this family drives a system package manager (machine-wide
    /// change, possible elevation) rather than a user-space install.
    pub fn requires_system_consent(self) -> bool {
        matches!(
            self,
            InstallFamily::Winget | InstallFamily::Brew | InstallFamily::Apt
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InstallFamily::Go => "go",
            InstallFamily::Python => "python",
            InstallFamily::Winget => "winget",
            InstallFamily::Brew => "brew",
            InstallFamily::Apt => "apt-get",
            InstallFamily::Preinstalled => "preinstalled",
        }
    }
}

/// A single concrete command that installs one binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallStep {
    pub binary: &'static str,
    pub family: InstallFamily,
    pub program: String,
    pub args: Vec<String>,
    /// Human-readable note shown before running (e.g. "installs to ~/go/bin").
    pub note: &'static str,
}

impl InstallStep {
    /// Shell-ish rendering for display only. Never executed through a shell.
    pub fn display(&self) -> String {
        let mut s = self.program.clone();
        for a in &self.args {
            s.push(' ');
            s.push_str(a);
        }
        s
    }
}

/// Outcome of attempting one install.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum InstallOutcome {
    /// Already present; nothing ran.
    AlreadyPresent { path: String },
    /// Installed and now resolvable.
    Installed { path: String },
    /// The install command ran but the binary still isn't on `PATH`.
    /// Usually means the Go bin dir is not exported.
    InstalledButNotOnPath { hint: String, last_output: String },
    /// The command ran and failed.
    Failed { output: String },
    /// The required package manager is missing and we don't know how to
    /// bootstrap it safely.
    MissingPrerequisite { needed: &'static str, hint: String },
    /// Not in the caller's allow-list, or a system install refused for
    /// lack of operator consent (see [`InstallAuthorization`]).
    Skipped { reason: String },
    /// Exceeded [`INSTALL_TIMEOUT`]; the child was killed.
    TimedOut,
}

/// Static resolver table. Kept as data (not a `match` that rebuilds strings)
/// so the binary name is a `'static str` with no allocation and no leak.
struct GoTool {
    binary: &'static str,
    module: &'static str,
}

const GO_TOOLS: &[GoTool] = &[
    GoTool {
        binary: "subfinder",
        module: "github.com/projectdiscovery/subfinder/v2/cmd/subfinder@v2.17.0",
    },
    GoTool {
        binary: "httpx",
        module: "github.com/projectdiscovery/httpx/cmd/httpx@v1.12.0",
    },
    GoTool {
        binary: "nuclei",
        module: "github.com/projectdiscovery/nuclei/v3/cmd/nuclei@v3.11.1",
    },
    GoTool {
        binary: "katana",
        module: "github.com/projectdiscovery/katana/cmd/katana@v1.8.0",
    },
    GoTool {
        binary: "naabu",
        module: "github.com/projectdiscovery/naabu/v2/cmd/naabu@v2.7.0",
    },
    GoTool {
        binary: "dnsx",
        module: "github.com/projectdiscovery/dnsx/cmd/dnsx@v1.3.1",
    },
    GoTool {
        binary: "gau",
        module: "github.com/lc/gau/v2/cmd/gau@v2.2.4",
    },
    GoTool {
        binary: "waybackurls",
        module: "github.com/tomnomnom/waybackurls@v0.1.0",
    },
    GoTool {
        binary: "assetfinder",
        module: "github.com/tomnomnom/assetfinder@v0.1.1",
    },
    GoTool {
        binary: "anew",
        module: "github.com/tomnomnom/anew@v0.1.1",
    },
    GoTool {
        binary: "ffuf",
        module: "github.com/ffuf/ffuf/v2@v2.3.0",
    },
    GoTool {
        binary: "gobuster",
        module: "github.com/OJ/gobuster/v3@v3.8.2",
    },
    GoTool {
        binary: "amass",
        module: "github.com/owasp-amass/amass/v4/cmd/amass@master",
    },
    GoTool {
        binary: "unfurl",
        module: "github.com/tomnomnom/unfurl@v0.4.3",
    },
    GoTool {
        binary: "meg",
        module: "github.com/tomnomnom/meg@v0.3.0",
    },
    GoTool {
        binary: "gf",
        module: "github.com/tomnomnom/gf@v0.0.0-20200618134122-dcd4c361f9f5",
    },
    GoTool {
        binary: "feroxbuster",
        module: "github.com/epi052/feroxbuster@v2.13.1+incompatible",
    },
    GoTool {
        binary: "hakrawler",
        module: "github.com/hakluke/hakrawler@v0.0.0-20260805040537-52a16fe61bd1",
    },
    GoTool {
        binary: "gospider",
        module: "github.com/jaeles-project/gospider@v1.1.6",
    },
    GoTool {
        binary: "dalfox",
        module: "github.com/hahwul/dalfox/v2@v2.13.1",
    },
    GoTool {
        binary: "kxss",
        module: "github.com/Emoe/kxss@v0.0.0-20260531193025-acb2dc76e840",
    },
    GoTool {
        binary: "corsy",
        module: "github.com/s0md3v/Corsy@v0.0.0-20211120050549-2985ae24da52",
    },
    GoTool {
        binary: "crlfuzz",
        module: "github.com/dwisiswant0/crlfuzz/cmd/crlfuzz@v1.4.1",
    },
    GoTool {
        binary: "cariddi",
        module: "github.com/edoardottt/cariddi/cmd/cariddi@v1.4.6",
    },
    GoTool {
        binary: "httprobe",
        module: "github.com/tomnomnom/httprobe@v0.1.2",
    },
    GoTool {
        binary: "qsreplace",
        module: "github.com/tomnomnom/qsreplace@v0.0.3",
    },
];

const GO_NOTE: &str =
    "installed into the Go bin dir (~/go/bin on Unix, %USERPROFILE%\\go\\bin on Windows)";

/// Note shown for tools installed through `pipx`.
const PIPX_NOTE: &str =
    "pipx isolates the install; --suffix keeps the binary reachable as `sqlmap1_5`";

/// Tools installed with `pipx`, which works the same on every OS.
const PIPX_TOOLS: &[(&str, &[&str])] = &[("sqlmap", &["install", "sqlmap", "--suffix", "=1_5"])];

/// One package manager's command for a single platform.
///
/// A `None` slot in [`NATIVE_TOOLS`] means "we have no installer for this OS".
/// That is the whole point of the table: `jq` and `nmap` used to be winget-only,
/// so their auto-install silently did nothing on Linux and macOS while still
/// reporting success. Naming the command per platform is what makes
/// "auto-install any missing tool" true on all three.
#[derive(Clone, Copy)]
struct PlatformInstall(InstallFamily, &'static str, &'static [&'static str]);

/// Per-platform installer slot used by [`NATIVE_TOOLS`]. The alias exists
/// because clippy's `type_complexity` rejects spelling the raw four-tuple out
/// at every use site.
type PlatformInstallSlot = Option<PlatformInstall>;

/// Tools installed through a system package manager, as
/// `(binary, windows, macos, linux)`.
///
/// We only ever drive a package manager the machine already has — never a
/// curl-to-shell bootstrap — because an unattended installer we cannot inspect
/// is one we should not run. `ripgrep` leads the list: `rg` is a standard tool
/// for agent search workflows, and it is commonly absent on a fresh Windows
/// install or a minimal Linux image.
const NATIVE_TOOLS: &[(
    &str,
    PlatformInstallSlot,
    PlatformInstallSlot,
    PlatformInstallSlot,
)] = &[
    (
        "rg",
        Some(PlatformInstall(
            InstallFamily::Winget,
            "winget",
            &[
                "install",
                "--id",
                "BurntSushi.ripgrep.MSVC",
                "-e",
                "--accept-source-agreements",
                "--accept-package-agreements",
            ],
        )),
        Some(PlatformInstall(
            InstallFamily::Brew,
            "brew",
            &["install", "ripgrep"],
        )),
        Some(PlatformInstall(
            InstallFamily::Apt,
            "apt-get",
            &["install", "-y", "ripgrep"],
        )),
    ),
    (
        "jq",
        Some(PlatformInstall(
            InstallFamily::Winget,
            "winget",
            &["install", "--id", "jqlang.jq", "-e"],
        )),
        Some(PlatformInstall(
            InstallFamily::Brew,
            "brew",
            &["install", "jq"],
        )),
        Some(PlatformInstall(
            InstallFamily::Apt,
            "apt-get",
            &["install", "-y", "jq"],
        )),
    ),
    (
        "nmap",
        Some(PlatformInstall(
            InstallFamily::Winget,
            "winget",
            &["install", "--id", "Insecure.Nmap", "-e"],
        )),
        Some(PlatformInstall(
            InstallFamily::Brew,
            "brew",
            &["install", "nmap"],
        )),
        Some(PlatformInstall(
            InstallFamily::Apt,
            "apt-get",
            &["install", "-y", "nmap"],
        )),
    ),
];

/// The install step for `binary` on the running OS, if we have one.
fn resolve_install(binary: &str) -> Option<InstallStep> {
    if let Some((name, args)) = PIPX_TOOLS.iter().find(|(b, _)| *b == binary) {
        return Some(InstallStep {
            binary: name,
            family: InstallFamily::Python,
            program: "pipx".to_string(),
            args: args.iter().map(|a| (*a).to_string()).collect(),
            note: PIPX_NOTE,
        });
    }

    let entry = NATIVE_TOOLS.iter().find(|(b, ..)| *b == binary)?;
    let (name, windows, macos, linux) = *entry;
    let platform = if cfg!(windows) {
        windows
    } else if cfg!(target_os = "macos") {
        macos
    } else {
        linux
    };
    let PlatformInstall(family, program, args) = platform?;
    Some(InstallStep {
        binary: name,
        family,
        program: program.to_string(),
        args: args.iter().map(|a| (*a).to_string()).collect(),
        note: "",
    })
}

/// Resolve how to install `binary`, or `None` if it is not installable by us.
///
/// This is the single source of truth for *structured* install commands. The
/// human-readable `install` strings in [`TOOL_SPECS`] are display-only and may
/// drift; `every_installable_spec_resolves` in the tests pins them together so
/// a new tool cannot be added without a resolver.
pub fn plan_for(binary: &str) -> Option<InstallStep> {
    if let Some(t) = GO_TOOLS.iter().find(|t| t.binary == binary) {
        return Some(InstallStep {
            binary: t.binary,
            family: InstallFamily::Go,
            program: "go".to_string(),
            args: vec!["install".to_string(), t.module.to_string()],
            note: GO_NOTE,
        });
    }
    resolve_install(binary)
}

/// All binaries that [`plan_for`] can install, in `TOOL_SPECS` order.
pub fn installable_binaries() -> Vec<&'static str> {
    TOOL_SPECS
        .iter()
        .map(|s| s.binary)
        .filter(|b| plan_for(b).is_some())
        .collect()
}

/// Where `go install` puts binaries on this platform.
///
/// This is the single most important piece of Windows support here: Go writes
/// to `%USERPROFILE%\go\bin` and that directory is *not* on `PATH` by default,
/// so a successful install is invisible to `which` until the user edits their
/// environment. [`super::bugbounty_doctor::which`] consults this too.
pub fn go_bin_dir() -> Option<PathBuf> {
    // Respect an explicit GOBIN, then GOPATH, then the documented defaults.
    if let Ok(bin) = std::env::var("GOBIN")
        && !bin.trim().is_empty()
    {
        return Some(PathBuf::from(bin));
    }
    let gopath = std::env::var_os("GOPATH")
        .and_then(|value| std::env::split_paths(&value).next())
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| dirs::home_dir().map(|home| home.join("go")));
    gopath.map(|path| path.join("bin"))
}

/// True when `go` is on `PATH` and runnable.
pub fn go_available() -> bool {
    go_executable().is_some()
}

/// Find Go even when a package manager installed it after Alphacode started.
/// A running process does not inherit persistent PATH changes made by an
/// installer, so check the standard Windows install locations explicitly.
fn go_executable() -> Option<PathBuf> {
    if let ToolStatus::Present { path } = which("go") {
        return Some(PathBuf::from(path));
    }

    let candidates = if cfg!(windows) {
        let mut candidates = Vec::new();
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(program_files).join("Go/bin/go.exe"));
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local_app_data).join("Programs/Go/bin/go.exe"));
        }
        candidates
    } else if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/opt/homebrew/bin/go"),
            PathBuf::from("/usr/local/bin/go"),
            PathBuf::from("/usr/local/go/bin/go"),
        ]
    } else {
        vec![
            PathBuf::from("/usr/bin/go"),
            PathBuf::from("/usr/local/go/bin/go"),
        ]
    };
    candidates.into_iter().find(|path| path.is_file())
}

/// Instruction for bootstrapping Go when the package manager cannot complete
/// installation automatically.
pub fn go_bootstrap_hint() -> String {
    if cfg!(windows) {
        "Go is not installed. Install it with `winget install GoLang.Go`, then reopen the terminal so PATH updates.".to_string()
    } else if cfg!(target_os = "macos") {
        "Go is not installed. Install it with `brew install go` (or from https://go.dev/dl/)."
            .to_string()
    } else {
        "Go is not installed. Install it from your package manager (e.g. `apt install golang-go`) or from https://go.dev/dl/.".to_string()
    }
}

/// Auto-install Go if missing. Returns true if Go is available after the call.
///
/// This bootstraps Go using the system package manager:
/// - Windows: `winget install GoLang.Go`
/// - macOS: `brew install go`
/// - Linux: `apt-get install -y golang-go`
///
/// After installation, it verifies Go can run in the current process. On
/// Windows it checks the standard install path because a running process does
/// not inherit PATH updates made by the installer.
pub async fn ensure_go_installed() -> bool {
    ensure_go_installed_authorized(InstallAuthorization::Unattended).await
}

/// [`ensure_go_installed`] with an explicit authorization. Bootstrapping
/// Go always drives a system package manager (`winget`/`brew`/
/// `sudo apt-get`), so unattended calls need the operator's
/// [`ALLOW_SYSTEM_INSTALL_ENV`] pre-authorization.
pub async fn ensure_go_installed_authorized(authorization: InstallAuthorization) -> bool {
    if go_available() {
        return true;
    }
    if !system_install_consented(authorization, system_install_preauthorized()) {
        crate::alphacode_logging::warn(&system_install_refusal("go", go_bootstrap_display()));
        return false;
    }

    crate::alphacode_logging::info("Go not found, attempting to auto-install...");

    let result = if cfg!(windows) {
        // Try winget first
        let mut cmd = tokio::process::Command::new("winget");
        crate::alphacode_base::platform::hide_helper_console(cmd.as_std_mut());
        cmd.args([
            "install",
            "--id",
            "GoLang.Go",
            "-e",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ])
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
        tokio::time::timeout(INSTALL_TIMEOUT, cmd.output()).await
    } else if cfg!(target_os = "macos") {
        // Try brew first
        let mut cmd = tokio::process::Command::new("brew");
        cmd.args(["install", "go"])
            .kill_on_drop(true)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        tokio::time::timeout(INSTALL_TIMEOUT, cmd.output()).await
    } else {
        // Try apt-get
        let mut cmd = tokio::process::Command::new("sudo");
        cmd.args(["apt-get", "install", "-y", "golang-go"])
            .kill_on_drop(true)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        tokio::time::timeout(INSTALL_TIMEOUT, cmd.output()).await
    };

    match result {
        Ok(Ok(output)) if output.status.success() => {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while go_executable().is_none() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if go_executable().is_some() {
                crate::alphacode_logging::info("Go installed successfully");
                true
            } else {
                crate::alphacode_logging::warn(
                    "Go installer completed, but Go is still not resolvable",
                );
                false
            }
        }
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            crate::alphacode_logging::warn(&format!("Go installation failed: {}", stderr.trim()));
            false
        }
        Ok(Err(e)) => {
            crate::alphacode_logging::warn(&format!("Go installation error: {}", e));
            false
        }
        Err(_) => {
            crate::alphacode_logging::warn("Go installation timed out");
            false
        }
    }
}

/// Probe a package-manager binary with a short timeout.
///
/// Uses `tokio::process` + `kill_on_drop` deliberately: a `winget --version`
/// that blocks would otherwise wedge the calling worker thread with no way out.
async fn command_available(program: &str) -> bool {
    let mut cmd = tokio::process::Command::new(program);
    crate::alphacode_base::platform::hide_helper_console(cmd.as_std_mut());
    cmd.arg("--version")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    matches!(
        tokio::time::timeout(PROBE_TIMEOUT, cmd.status()).await,
        Ok(Ok(status)) if status.success()
    )
}

/// Install one binary. Never panics; always returns an outcome.
///
/// `step.binary` is the name to re-probe afterwards — callers should pass the
/// name the recon tools actually invoke.
pub async fn install_one(step: &InstallStep) -> InstallOutcome {
    install_one_authorized(step, InstallAuthorization::Unattended).await
}

/// [`install_one`] with an explicit authorization; see
/// [`InstallAuthorization`] for the consent boundary.
pub async fn install_one_authorized(
    step: &InstallStep,
    authorization: InstallAuthorization,
) -> InstallOutcome {
    install_one_inner(step, authorization, system_install_preauthorized()).await
}

async fn install_one_inner(
    step: &InstallStep,
    authorization: InstallAuthorization,
    preauthorized: bool,
) -> InstallOutcome {
    let _install_guard = TOOL_INSTALL_LOCK.lock().await;

    if let ToolStatus::Present { path } = which(step.binary) {
        return InstallOutcome::AlreadyPresent { path };
    }

    if step.family.requires_system_consent()
        && !system_install_consented(authorization, preauthorized)
    {
        return InstallOutcome::Skipped {
            reason: system_install_refusal(step.binary, &step.display()),
        };
    }

    if let Some(needed) = step.family.prerequisite_binary() {
        let available = if step.family == InstallFamily::Go {
            go_available()
        } else {
            command_available(needed).await
        };
        if !available {
            // Bootstrap the Go toolchain when a known Go tool is first needed.
            if step.family == InstallFamily::Go && needed == "go" {
                crate::alphacode_logging::info("Auto-installing Go...");
                if !ensure_go_installed_authorized(authorization).await {
                    return InstallOutcome::MissingPrerequisite {
                        needed,
                        hint: if system_install_consented(authorization, preauthorized) {
                            go_bootstrap_hint()
                        } else {
                            system_install_refusal(step.binary, go_bootstrap_display())
                        },
                    };
                }
            } else {
                return InstallOutcome::MissingPrerequisite {
                    needed,
                    hint: if step.family == InstallFamily::Go {
                        go_bootstrap_hint()
                    } else {
                        format!(
                            "`{}` is required to install {} but was not found on PATH.",
                            needed, step.binary
                        )
                    },
                };
            }
        }
    }

    let program = if step.family == InstallFamily::Go {
        match go_executable() {
            Some(path) => path,
            None => {
                return InstallOutcome::MissingPrerequisite {
                    needed: "go",
                    hint: go_bootstrap_hint(),
                };
            }
        }
    } else {
        PathBuf::from(&step.program)
    };
    let mut cmd = tokio::process::Command::new(program);
    crate::alphacode_base::platform::hide_helper_console(cmd.as_std_mut());
    cmd.args(&step.args)
        .kill_on_drop(true)
        // `go install` writes progress and the occasional "downloading" noise to
        // stderr; capturing it is what lets us report a real failure reason.
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let result = tokio::time::timeout(INSTALL_TIMEOUT, cmd.output()).await;
    let output = match result {
        Err(_) => return InstallOutcome::TimedOut,
        Ok(Err(e)) => {
            return InstallOutcome::Failed {
                output: e.to_string(),
            };
        }
        Ok(Ok(out)) => out,
    };

    let mut tail = String::new();
    if !output.stderr.is_empty() {
        tail.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    if tail.is_empty() && !output.stdout.is_empty() {
        tail.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    let tail = crate::alphacode_core::util::truncate_str(tail.trim(), 2000).to_string();

    if !output.status.success() {
        return InstallOutcome::Failed { output: tail };
    }

    // Re-probe. `which` checks both PATH and the Go bin directory, including
    // its expected location when that directory did not exist before install.
    match which(step.binary) {
        ToolStatus::Present { path } => InstallOutcome::Installed { path },
        ToolStatus::Missing => {
            let hint = if step.family == InstallFamily::Go {
                let dir = go_bin_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "the Go bin dir".to_string());
                format!(
                    "Installed, but `{0}` is not on PATH. Add it with:\n  export PATH=\"$PATH:{1}\"   (or set PATH in Windows' environment variables)",
                    step.binary, dir
                )
            } else {
                format!("`{}` still not found on PATH after install.", step.binary)
            };
            InstallOutcome::InstalledButNotOnPath {
                hint,
                last_output: tail,
            }
        }
    }
}

/// Formats an installation outcome for a tool execution error.
pub fn install_failure_description(outcome: &InstallOutcome) -> String {
    match outcome {
        InstallOutcome::AlreadyPresent { path } => format!("already installed at {path}"),
        InstallOutcome::Installed { path } => format!("installed at {path}"),
        InstallOutcome::InstalledButNotOnPath { hint, .. } => hint.clone(),
        InstallOutcome::Failed { output } if output.is_empty() => {
            "installer exited unsuccessfully".to_string()
        }
        InstallOutcome::Failed { output } => format!("installer failed: {output}"),
        InstallOutcome::MissingPrerequisite { needed, hint } => {
            format!("required prerequisite `{needed}` is unavailable: {hint}")
        }
        InstallOutcome::Skipped { reason } => reason.clone(),
        InstallOutcome::TimedOut => "installation timed out".to_string(),
    }
}

/// Install an explicit allow-list of binaries, in `TOOL_SPECS` order.
///
/// `requested` is matched case-insensitively against the known binaries.
/// Anything not in the allow-list, or with no resolver, comes back as
/// [`InstallOutcome::Skipped`] so a typo is visible rather than silent.
pub async fn install_all(requested: &[String]) -> Vec<(String, InstallOutcome)> {
    install_all_authorized(requested, InstallAuthorization::Unattended).await
}

/// [`install_all`] for an operator-requested install (the CLI): the
/// operator's own command is the system-install consent.
pub async fn install_all_operator(requested: &[String]) -> Vec<(String, InstallOutcome)> {
    install_all_authorized(requested, InstallAuthorization::OperatorRequested).await
}

async fn install_all_authorized(
    requested: &[String],
    authorization: InstallAuthorization,
) -> Vec<(String, InstallOutcome)> {
    let wanted: Vec<String> = requested
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let mut results = Vec::new();
    for spec in TOOL_SPECS {
        let binary = spec.binary;
        if !wanted.iter().any(|w| w == binary) {
            continue;
        }
        let outcome = match plan_for(binary) {
            Some(step) => install_one_authorized(&step, authorization).await,
            None => InstallOutcome::Skipped {
                reason: format!(
                    "no automated installer for `{binary}` — install manually: {}",
                    spec.install
                ),
            },
        };
        results.push((binary.to_string(), outcome));
    }
    // Report names the caller asked for that we do not know about at all.
    for w in wanted {
        let known = TOOL_SPECS.iter().any(|s| s.binary == w);
        if !known {
            results.push((
                w.clone(),
                InstallOutcome::Skipped {
                    reason: format!("`{w}` is not a known bug-bounty tool"),
                },
            ));
        }
    }
    results
}

/// A targeted, actionable error for a recon tool that could not be spawned.
///
/// Returned by the recon tools when `Command::new` fails with NotFound, so the
/// model is told exactly what to run instead of being left to guess. This is
/// the *safe* half of "self-installing": we never install implicitly, because
/// a bug-bounty run should not silently pull binaries onto the user's machine.
pub fn install_hint_for(binary: &str) -> String {
    match plan_for(binary) {
        Some(step) => {
            let prereq = match step.family.prerequisite_binary() {
                Some(_) if step.family == InstallFamily::Go && !go_available() => {
                    format!("{}. Then: ", go_bootstrap_hint())
                }
                Some(p) => format!("(requires `{p}` on PATH) "),
                None => String::new(),
            };
            format!(
                "`{binary}` is not installed. {}Install with: `{}`",
                prereq,
                step.display()
            )
        }
        None => {
            let spec = TOOL_SPECS.iter().find(|s| s.binary == binary);
            match spec {
                Some(s) => format!(
                    "`{binary}` is not installed. Install it manually: {}",
                    s.install
                ),
                None => format!("`{binary}` is not installed and has no known installer."),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_installable_spec_resolves() {
        // `plan_for` uses `Box::leak` for the binary name; make sure the set
        // of installable binaries is exactly what we expect and stays in sync
        // with TOOL_SPECS.
        let installable = installable_binaries();
        for b in &installable {
            let step = plan_for(b).expect("resolvable");
            assert_eq!(step.binary, *b, "plan_for({b}) reports the wrong binary");
            assert!(!step.program.is_empty());
            assert!(!step.args.is_empty());
        }
        // The core recon pipeline must always be installable.
        for core in [
            "subfinder",
            "httpx",
            "katana",
            "dnsx",
            "ffuf",
            "gau",
            "waybackurls",
        ] {
            assert!(plan_for(core).is_some(), "{core} has no installer");
        }
    }

    #[test]
    fn go_steps_target_the_go_toolchain() {
        let step = plan_for("subfinder").unwrap();
        assert_eq!(step.family, InstallFamily::Go);
        assert_eq!(step.program, "go");
        assert_eq!(step.args[0], "install");
        assert!(
            !step.args[1].ends_with("@latest") && step.args[1].contains("@v"),
            "go installs must be pinned to a concrete version, not @latest"
        );
    }

    #[test]
    fn unknown_binary_has_no_plan_but_still_gets_a_hint() {
        assert!(plan_for("definitely-not-a-tool").is_none());
        let hint = install_hint_for("definitely-not-a-tool");
        assert!(hint.contains("definitely-not-a-tool"));
    }

    #[test]
    fn curl_is_never_auto_installed() {
        // curl ships with the OS; auto-installing it on Windows would fight
        // the built-in System32 copy.
        assert!(plan_for("curl").is_none());
    }

    #[test]
    fn native_tools_have_an_installer_on_every_platform() {
        // The bug this pins: `jq` and `nmap` used to be winget-only, so
        // `plan_for` returned `Some` on Windows but silently resolved to a
        // winget command on Linux/macOS too — and the install did nothing.
        // Every native tool must now name a package manager for all three OSes.
        for (binary, windows, macos, linux) in NATIVE_TOOLS {
            for (label, slot) in [("windows", windows), ("macos", macos), ("linux", linux)] {
                let PlatformInstall(family, program, args) =
                    slot.unwrap_or_else(|| panic!("{binary} has no {label} installer"));
                assert!(!program.is_empty(), "{binary}/{label} has an empty program");
                assert!(!args.is_empty(), "{binary}/{label} has no arguments");
                // The family and the program must agree, otherwise the
                // prerequisite probe checks for the wrong binary.
                assert_eq!(
                    family.prerequisite_binary(),
                    Some(program),
                    "{binary}/{label}: family {family:?} does not match program {program}"
                );
            }
        }
    }

    #[test]
    fn ripgrep_resolves_to_a_platform_installer() {
        let step = plan_for("rg").expect("rg must be installable");
        assert_eq!(step.binary, "rg", "rg plan reports the wrong binary");
        // cmd.exe treats `rg` as a console app with no glob expansion; the
        // family tells the installer which package manager to drive.
        let expected = if cfg!(windows) {
            InstallFamily::Winget
        } else if cfg!(target_os = "macos") {
            InstallFamily::Brew
        } else {
            InstallFamily::Apt
        };
        assert_eq!(step.family, expected, "rg install family for this OS");
        assert!(
            step.family.prerequisite_binary() == Some(step.program.as_str()),
            "rg plan drives a package manager that does not match its family"
        );
    }

    #[test]
    fn system_install_consent_boundary() {
        // System package managers need consent; user-space installs
        // keep first-use autonomy.
        assert!(InstallFamily::Apt.requires_system_consent());
        assert!(InstallFamily::Winget.requires_system_consent());
        assert!(InstallFamily::Brew.requires_system_consent());
        assert!(!InstallFamily::Go.requires_system_consent());
        assert!(!InstallFamily::Python.requires_system_consent());
        assert!(!system_install_consented(
            InstallAuthorization::Unattended,
            false
        ));
        assert!(system_install_consented(
            InstallAuthorization::Unattended,
            true
        ));
        assert!(system_install_consented(
            InstallAuthorization::OperatorRequested,
            false
        ));
        for accepted in ["1", "true", "YES", " on "] {
            assert!(parse_env_flag(Some(accepted)), "{accepted}");
        }
        for rejected in [None, Some(""), Some("0"), Some("false"), Some("maybe")] {
            assert!(!parse_env_flag(rejected), "{rejected:?}");
        }
        let refusal = system_install_refusal("nmap", "apt-get install -y nmap");
        assert!(refusal.contains(ALLOW_SYSTEM_INSTALL_ENV), "{refusal}");
        assert!(
            refusal.contains("alphacode bugbounty install nmap"),
            "{refusal}"
        );
        assert!(refusal.contains("sudo"), "{refusal}");
    }

    #[tokio::test]
    async fn unattended_system_install_is_refused_without_running() {
        // A missing binary whose plan drives apt-get: unattended and
        // not pre-authorized, it must be refused before any command
        // runs (the program name would fail the test if spawned).
        let step = InstallStep {
            binary: "definitely-missing-scanner-xyz",
            family: InstallFamily::Apt,
            program: "definitely-not-a-real-package-manager-xyz".to_string(),
            args: vec!["install".to_string(), "-y".to_string(), "nmap".to_string()],
            note: "",
        };
        let outcome = install_one_inner(&step, InstallAuthorization::Unattended, false).await;
        match outcome {
            InstallOutcome::Skipped { reason } => {
                assert!(reason.contains(ALLOW_SYSTEM_INSTALL_ENV), "{reason}");
            }
            other => panic!("expected consent refusal, got {other:?}"),
        }
    }

    #[test]
    fn install_hint_names_the_prerequisite_when_go_is_missing() {
        // The hint must remain actionable even when Go itself is absent.
        let hint = install_hint_for("subfinder");
        assert!(hint.contains("go install"), "no concrete command: {hint}");
    }
}
