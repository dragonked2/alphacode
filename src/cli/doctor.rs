//! `alphacode doctor` — one command that answers "why isn't this working?".
//!
//! AlphaCode had three separate diagnostics, each reachable only by remembering
//! which one you wanted: `auth doctor` (credentials), `provider-doctor`
//! (end-to-end model checkpoints), and `bugbounty doctor` (recon toolchain).
//! None of them looked at the things that break a session on a new machine —
//! terminal capability, terminal width, leftover processes holding the console,
//! emoji/styling configuration. The most common first-run failures were
//! therefore invisible from the CLI.
//!
//! `doctor` is the top-level entry point. It is read-only: it probes and
//! reports, and points at the deeper command when a section needs one.
//!
//! Output is rendered through
//! [`alphacode_core::output_enhance`](crate::alphacode_core::output_enhance),
//! so it respects `NO_COLOR`, non-TTY output, and terminal width — a diagnostic
//! that emits escape garbage into a bug report is worse than no diagnostic.

use anyhow::Result;

use crate::alphacode_core::console;
use crate::alphacode_core::output_enhance as enhance;

/// One section of the report. `ok` is `None` for informational rows that are
/// not pass/fail (versions, paths).
struct Check {
    label: String,
    ok: Option<bool>,
    detail: String,
}

impl Check {
    fn pass(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ok: Some(true),
            detail: detail.into(),
        }
    }

    fn fail(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ok: Some(false),
            detail: detail.into(),
        }
    }

    fn info(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ok: None,
            detail: detail.into(),
        }
    }
}

pub fn run_doctor(json: bool) -> Result<()> {
    // The PATH probe and the setup checks are independent (config, update
    // metadata and session presence vs. directory listings), so overlap
    // them: doctor latency becomes the slower of the two instead of their
    // sum. Output order is unchanged. If the thread cannot spawn, fall
    // back to the old sequential order.
    let (checks, tools) = std::thread::scope(|scope| {
        let probe = std::thread::Builder::new()
            .name("alphacode-doctor-probe".to_string())
            .spawn_scoped(scope, crate::alphacode_app_core::bugbounty_doctor::probe);
        let checks = collect_checks();
        let tools = match probe {
            Ok(handle) => match handle.join() {
                Ok(tools) => tools,
                Err(panic) => std::panic::resume_unwind(panic),
            },
            Err(_) => crate::alphacode_app_core::bugbounty_doctor::probe(),
        };
        (checks, tools)
    });
    let failed = checks.iter().filter(|c| c.ok == Some(false)).count();

    if json {
        render_json(&checks, &tools, failed)?;
    } else {
        render_human(&checks, &tools, failed);
    }

    // A health check that always exits 0 cannot gate a pipeline, and gating a
    // pipeline is the single most common reason to run `doctor` from a
    // script. Exit non-zero when a check failed so `alphacode doctor` is
    // usable as a CI precondition.
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn collect_checks() -> Vec<Check> {
    let mut checks = Vec::new();

    // ── Build ────────────────────────────────────────────────────────────
    checks.push(Check::pass(
        "version",
        format!("alphacode {}", crate::alphacode_build_meta::version()),
    ));
    if let Ok(cwd) = std::env::current_dir()
        && super::startup::cwd_inside_build_output(&cwd)
    {
        checks.push(Check::fail(
            "working directory",
            format!(
                "{} is inside Cargo build output (target/); relative paths resolve there, not at the project root — cd to the project root",
                cwd.display()
            ),
        ));
    }
    checks.push(Check::info(
        "binary",
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "<unknown>".to_string()),
    ));

    // ── Terminal ─────────────────────────────────────────────────────────
    // Width and styling are the two settings that produce the most confusing
    // "it looks broken" reports, and neither is visible from the TUI.
    let width = console::terminal_width();
    checks.push(if width < console::MIN_USABLE_WIDTH + 20 {
        Check::fail(
            "terminal width",
            format!("{width} columns — very narrow; panels and tables will collapse"),
        )
    } else {
        Check::pass("terminal width", format!("{width} columns"))
    });
    checks.push(Check::info(
        "styling",
        if console::ansi_enabled() {
            "color enabled".to_string()
        } else {
            "color disabled (not a TTY, NO_COLOR, quiet mode, or TERM=dumb)".to_string()
        },
    ));
    checks.push(Check::info(
        "unicode",
        if console::unicode_supported() {
            "box-drawing supported".to_string()
        } else {
            "ASCII fallback (set ALPHACODE_ASCII=0 to force Unicode)".to_string()
        },
    ));

    // ── Configuration ────────────────────────────────────────────────────
    let config = crate::config::config();
    checks.push(Check::info(
        "provider",
        if config.provider.default_provider.is_some() {
            "default provider set".to_string()
        } else {
            "using automatic provider selection".to_string()
        },
    ));
    checks.push(Check::info(
        "default model",
        match config.provider.default_model.as_deref() {
            Some(model) => public_model_label(model),
            None => "<automatic>".to_string(),
        },
    ));
    checks.push(Check::info(
        "emoji",
        if crate::output_style::emoji_enabled() {
            "enabled".to_string()
        } else {
            "disabled (display.emoji = false)".to_string()
        },
    ));

    // ── Auto-update ──────────────────────────────────────────────────────
    // Auto-update runs on a background thread with no TUI affordance, so the
    // first question anyone has when it does not fire is "did it even run?".
    // Answer it from the same gates the updater uses, plus the on-disk
    // throttle state, rather than asking them to grep a log file.
    checks.push(Check::pass(
        "build type",
        if crate::update::is_release_build() {
            "release build (updates come from GitHub releases)".to_string()
        } else {
            "dev/source build (updates come from the local checkout)".to_string()
        },
    ));

    let update_metadata =
        crate::alphacode_app_core::update::UpdateMetadata::load().unwrap_or_default();
    checks.push(Check::info(
        "last update check",
        update_check_description(update_metadata.last_check, std::time::SystemTime::now()),
    ));

    checks.push(auto_update_check(
        crate::update::auto_update_skip_reason_now(!update_metadata.should_check()),
    ));

    // Answer "how do I update, and is it safe?" in the same output (P-10):
    // the exact command, the canonical install command for this platform,
    // and what an update will and will not touch.
    checks.push(Check::info("update command", update_command_detail()));
    checks.push(Check::info(
        "install command",
        install_command_detail(cfg!(windows)),
    ));
    checks.push(Check::info(
        "update safety",
        update_safety_detail(crate::update::is_release_build()),
    ));

    // ── Other sessions ───────────────────────────────────────────────────
    // Presence is identity-checked (a recycled pid owned by an unrelated
    // process is pruned, never reported), but a verified other session is
    // still not a failure: concurrent sessions are legitimate, and doctor
    // cannot distinguish an orphan holding this console from a session in
    // another terminal. Report it as information with the raw-mode hint,
    // and never fail the run (or a CI gate) for it.
    let live = crate::storage::session_presence();
    let self_pid = std::process::id();
    let other_pids: Vec<u32> = live
        .iter()
        .map(|p| p.pid)
        .filter(|pid| *pid != self_pid)
        .collect();
    checks.push(other_sessions_check(&other_pids));
    checks.extend(mcp_config_checks());
    checks.extend(environment_checks());
    checks.extend(platform_checks());

    checks
}

/// Environment layer (tools, LSP servers, provider credentials,
/// subscription logins, disk, signing) from `alphacode_platform`.
/// Warn rows carry their fix hint inline so the report is actionable
/// without a second lookup.
fn environment_checks() -> Vec<Check> {
    use crate::alphacode_platform::doctor_env::{CheckStatus, collect_env_checks};
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let alphacode_home = std::env::var_os("ALPHACODE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".alphacode"));
    collect_env_checks(&home, &alphacode_home)
        .into_iter()
        .map(|check| {
            let detail = match &check.fix_hint {
                Some(fix) => format!("{} — fix: {fix}", check.detail),
                None => check.detail.clone(),
            };
            match check.status {
                CheckStatus::Ok => Check::pass(check.label, detail),
                CheckStatus::Warn => Check::fail(check.label, detail),
                CheckStatus::Info => Check::info(check.label, detail),
            }
        })
        .collect()
}

/// Platform layer: model-catalog cache state, local model runtimes
/// (Ollama / LM Studio / llama.cpp discovery, bounded probes), and
/// `[models]` per-agent preference validation. All read-only; a
/// missing catalog or no local runtime is information, not failure.
fn platform_checks() -> Vec<Check> {
    let mut checks = Vec::new();
    let catalog = crate::alphacode_platform::cached_catalog();
    if catalog.is_empty() {
        checks.push(Check::info(
            "model catalog",
            "no cached catalog yet — it syncs in the background at startup",
        ));
    } else {
        let age_hours = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|now| now.as_secs().saturating_sub(catalog.fetched_at_unix) / 3600)
            .unwrap_or(0);
        checks.push(Check::pass(
            "model catalog",
            format!(
                "{} providers, {} models (synced {age_hours}h ago)",
                catalog.providers.len(),
                catalog.model_count()
            ),
        ));
    }

    let local = crate::alphacode_platform::local_models::discover_local_models(|key| {
        std::env::var(key).ok()
    });
    if local.is_empty() {
        checks.push(Check::info(
            "local models",
            "no local runtime answered (Ollama / LM Studio / llama.cpp)",
        ));
    } else {
        let names: Vec<String> = local
            .iter()
            .take(8)
            .map(|model| model.route_key())
            .collect();
        checks.push(Check::pass(
            "local models",
            format!(
                "{} discovered: {}{}",
                local.len(),
                names.join(", "),
                if local.len() > names.len() {
                    ", …"
                } else {
                    ""
                }
            ),
        ));
    }

    let prefs = crate::alphacode_platform::model_prefs();
    if !prefs.by_role.is_empty() {
        let warnings = prefs.validate_keys();
        if warnings.is_empty() {
            let entries: Vec<String> = prefs
                .by_role
                .iter()
                .map(|(role, model)| format!("{role}={model}"))
                .collect();
            checks.push(Check::pass(
                "model preferences",
                format!("[models] {}", entries.join(", ")),
            ));
        } else {
            for warning in warnings {
                checks.push(Check::fail("model preferences", warning));
            }
        }
    }
    checks
}

/// MCP servers whose configured command is a path that no longer exists
/// (e.g. a stale Store-app install path in ~/.alphacode/mcp.json) fail to
/// spawn on every session. Surface them once here with the fix, instead
/// of an ERROR line per connect attempt.
fn mcp_config_checks() -> Vec<Check> {
    let config = crate::mcp::McpConfig::load();
    let stale: Vec<String> = config
        .servers
        .iter()
        .filter(|(_, server)| server.is_enabled())
        .filter_map(|(name, server)| {
            stale_mcp_command(&server.command).map(|command| format!("{name} ({command})"))
        })
        .collect();
    let mut checks = vec![mcp_stale_check(stale)];
    // Trust rows: unpinned/changed provenance pins, shell-wrapper commands,
    // unpinned npx packages, remote plain-http URLs. A changed pin is a
    // hard refusal at connect time; the rest are warnings the user should
    // see before the server next runs. Doctor is read-only: it never
    // records or approves a pin.
    let warnings = crate::mcp::doctor_warnings(&config);
    if warnings.is_empty() {
        if config.servers.values().any(|server| server.is_enabled()) {
            checks.push(Check::pass(
                "mcp trust",
                "all enabled servers pinned; no shell wrappers, unpinned packages,                  or remote http URLs",
            ));
        }
    } else {
        for warning in warnings {
            checks.push(Check::fail(
                format!("mcp trust: {}", warning.server),
                format!("{} — fix: {}", warning.message, warning.fix),
            ));
        }
    }
    checks
}

/// A command is stale when it is spelled as a path (contains a separator)
/// but does not exist. Bare names resolve via PATH at spawn time and are
/// not judged here.
fn stale_mcp_command(command: &str) -> Option<&str> {
    let command = command.trim();
    if command.is_empty() || !(command.contains('/') || command.contains('\\')) {
        return None;
    }
    (!std::path::Path::new(command).exists()).then_some(command)
}

fn mcp_stale_check(stale: Vec<String>) -> Check {
    if stale.is_empty() {
        Check::pass("mcp config", "no stale server paths")
    } else {
        Check::fail(
            "mcp config",
            format!(
                "stale server command path(s): {} — update or remove these entries in \
                 ~/.alphacode/mcp.json",
                stale.join(", ")
            ),
        )
    }
}

/// The other-sessions row: pass when none, informational otherwise.
/// There is no distinguishable "verified orphan holding this console"
/// signal available to doctor, so this row never fails.
fn other_sessions_check(other_pids: &[u32]) -> Check {
    if other_pids.is_empty() {
        Check::pass("leftover processes", "none")
    } else {
        Check::info(
            "leftover processes",
            format!(
                "{} other alphacode session(s) running (pid {}) — concurrent sessions are \
                 normal. If this terminal seems stuck in raw mode, close those first.",
                other_pids.len(),
                other_pids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    }
}

/// The one explicit update command (P-10). Kept as a single source string so
/// doctor, help text, and tests cannot drift apart.
fn update_command_detail() -> &'static str {
    "alphacode update"
}

/// The canonical install command for the platform, matching the README's
/// published one-liners exactly.
fn install_command_detail(windows: bool) -> &'static str {
    if windows {
        "irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex"
    } else {
        "curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash"
    }
}

/// What an update preserves, stated from the updater's actual mechanics:
/// release installs replace only the binary (config, sessions, and memory
/// live outside it); source updates fast-forward only, so git stops rather
/// than overwriting local modifications.
fn update_safety_detail(release_build: bool) -> &'static str {
    if release_build {
        "updates replace only the alphacode binary; config, sessions, and local files are never touched"
    } else {
        "source updates use git pull --ff-only and stop rather than overwrite local changes; config and sessions live outside the checkout"
    }
}

fn auto_update_check(reason: Option<crate::update::AutoUpdateSkipReason>) -> Check {
    match reason {
        Some(crate::update::AutoUpdateSkipReason::Throttled) => Check::pass(
            "auto-update",
            "enabled; checked recently, next automatic check is scheduled",
        ),
        Some(reason) => Check::fail("auto-update", format!("not running — {reason}")),
        None => {
            let installs = default_auto_update_flag();
            Check::pass(
                "auto-update",
                if installs {
                    "enabled; installs automatically when a release is found"
                } else {
                    "enabled; notifies only (--auto-update is off)"
                },
            )
        }
    }
}

/// Render the leading status marker for a check row.
///
/// Deliberately not built from [`enhance::status_line`]: that helper emits
/// `indent + glyph + gap + message`, so using it with an empty message and
/// trimming would strip exactly the padding that aligns the labels below.
fn marker(check: &Check) -> String {
    let (token, label) = match check.ok {
        Some(true) => (enhance::PaletteToken::Success, enhance::PREFIX_OK),
        Some(false) => (enhance::PaletteToken::Warn, enhance::PREFIX_WARN),
        None => return " ".repeat(enhance::STATUS_INDENT + enhance::STATUS_GLYPH_WIDTH + 1),
    };
    let (r, g, b) = enhance::pick_for_terminal_bg(token);
    format!(
        "{}{}{} ",
        " ".repeat(enhance::STATUS_INDENT),
        enhance::rgb_escape(r, g, b, true),
        enhance::pad_end_to(&enhance::status_glyph(label), enhance::STATUS_GLYPH_WIDTH),
    )
}

/// Compact human duration for the update-check age, e.g. `12s`, `4m`, `3h`.
fn describe_age(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

fn update_check_description(
    last_check: std::time::SystemTime,
    now: std::time::SystemTime,
) -> String {
    use std::time::{Duration, SystemTime};
    if last_check == SystemTime::UNIX_EPOCH {
        return "never (check is due now)".to_string();
    }
    let Ok(elapsed) = now.duration_since(last_check) else {
        return "timestamp is in the future (check is due now)".to_string();
    };
    let interval = Duration::from_secs(30 * 60);
    if elapsed > interval {
        format!("{} ago (check is due now)", describe_age(elapsed.as_secs()))
    } else {
        format!(
            "{} ago (next automatic check in {})",
            describe_age(elapsed.as_secs()),
            describe_age(interval.saturating_sub(elapsed).as_secs())
        )
    }
}

/// The `--auto-update` default, read from clap rather than hardcoded here so
/// this row cannot drift away from what the argument parser actually does.
fn default_auto_update_flag() -> bool {
    use clap::Parser;
    // Parsing the full arg surface just to read one default is the kind of
    // cost doctor exists to diagnose; the default cannot change within a
    // process, so derive it from clap once and cache it.
    static DEFAULT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEFAULT.get_or_init(|| crate::cli::args::Args::parse_from(["alphacode"]).auto_update)
}

/// The model label to show, never the raw routing id.
///
/// Routing aliases (the free gateway resolves them server-side) must not reach
/// a diagnostic verbatim. A diagnostic that prints one re-introduces exactly
/// the internal detail the rest of the UI maps away, so resolve through the
/// same display-name layer the header uses.
fn public_model_label(model: &str) -> String {
    if let Some(name) = crate::alphacode_provider_metadata::internal_model_display_name(model) {
        return name.to_string();
    }
    if let Some(name) =
        crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(model)
    {
        return name.to_string();
    }
    model.to_string()
}

fn render_human(
    checks: &[Check],
    tools: &[crate::alphacode_app_core::bugbounty_doctor::ToolReport],
    failed: usize,
) {
    println!(
        "{}",
        crate::cli::output::CliOutput::section("AlphaCode doctor")
    );
    println!();

    // Column width is measured in display cells, not bytes: a label with a
    // wide glyph would otherwise push its detail one column to the right and
    // break the alignment of every row below it.
    let label_width = checks
        .iter()
        .map(|c| enhance::display_width(&c.label))
        .max()
        .unwrap_or(10);
    for check in checks {
        println!(
            "{}{}  {}",
            marker(check),
            enhance::pad_end_to(&check.label, label_width),
            check.detail
        );
    }

    // Summary first, then the deeper pointers: the summary is what a human
    // (or a CI log) reads; the pointers are what they read next.
    println!();
    if failed == 0 {
        println!(
            "{}",
            crate::cli::output::CliOutput::success("All checks passed")
        );
    } else {
        println!(
            "{}",
            crate::cli::output::CliOutput::error(&format!(
                "{failed} check{} need{} attention",
                if failed == 1 { "" } else { "s" },
                if failed == 1 { "s" } else { "" },
            ))
        );
    }

    println!();
    println!(
        "{}",
        crate::alphacode_app_core::bugbounty_doctor::render_markdown(tools)
    );
    println!();
    println!("Deeper diagnostics:");
    println!("  alphacode auth doctor      credentials and provider auth");
    println!("  alphacode provider-doctor  end-to-end model checkpoints");
    println!("  alphacode bugbounty doctor recon toolchain only");
}

fn render_json(
    checks: &[Check],
    tools: &[crate::alphacode_app_core::bugbounty_doctor::ToolReport],
    failed: usize,
) -> Result<()> {
    use serde_json::json;

    let rows = checks
        .iter()
        .map(|c| {
            json!({
                "label": c.label,
                "status": match c.ok {
                    Some(true) => "ok",
                    Some(false) => "warn",
                    None => "info",
                },
                "detail": c.detail,
            })
        })
        .collect::<Vec<_>>();

    let tool_rows = tools
        .iter()
        .map(|t| {
            json!({
                "binary": t.binary,
                "purpose": t.purpose,
                "present": matches!(t.status, crate::alphacode_app_core::bugbounty_doctor::ToolStatus::Present { .. }),
                "install_hint": t.install_hint,
            })
        })
        .collect::<Vec<_>>();

    let payload = json!({
        "version": crate::alphacode_build_meta::version(),
        "ok": failed == 0,
        "failed_checks": failed,
        "checks": rows,
        "recon_tools": tool_rows,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        auto_update_check, install_command_detail, mcp_stale_check, stale_mcp_command,
        update_check_description, update_command_detail, update_safety_detail,
    };
    use std::time::{Duration, SystemTime};

    /// Snapshot of the P-10 identity rows: doctor must answer "which version,
    /// where installed, which channel, how do I update" from its own output.
    /// The version/binary/channel rows are environment-dependent, so the
    /// snapshot pins the stable update rows verbatim.
    #[test]
    fn doctor_update_rows_snapshot() {
        let rows = [
            ("update command", update_command_detail()),
            ("install command (unix)", install_command_detail(false)),
            ("install command (windows)", install_command_detail(true)),
            ("update safety (release)", update_safety_detail(true)),
            ("update safety (source)", update_safety_detail(false)),
        ];
        let rendered = rows
            .iter()
            .map(|(label, detail)| format!("{label}: {detail}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            rendered,
            "\
update command: alphacode update
install command (unix): curl -fsSL https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.sh | bash
install command (windows): irm https://raw.githubusercontent.com/dragonked2/alphacode/main/scripts/install.ps1 | iex
update safety (release): updates replace only the alphacode binary; config, sessions, and local files are never touched
update safety (source): source updates use git pull --ff-only and stop rather than overwrite local changes; config and sessions live outside the checkout"
        );
    }

    #[test]
    fn doctor_collects_the_update_rows() {
        let labels: Vec<String> = super::collect_checks()
            .into_iter()
            .map(|c| c.label)
            .collect();
        for expected in [
            "version",
            "binary",
            "build type",
            "update command",
            "install command",
            "update safety",
        ] {
            assert!(
                labels.iter().any(|l| l == expected),
                "doctor output is missing the {expected:?} row; got {labels:?}"
            );
        }
    }

    #[test]
    fn update_check_reports_never_recent_due_and_future() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100_000);
        assert_eq!(
            update_check_description(SystemTime::UNIX_EPOCH, now),
            "never (check is due now)"
        );
        assert_eq!(
            update_check_description(now - Duration::from_secs(60), now),
            "1m ago (next automatic check in 29m)"
        );
        assert_eq!(
            update_check_description(now - Duration::from_secs(1801), now),
            "30m ago (check is due now)"
        );
        assert_eq!(
            update_check_description(now + Duration::from_secs(1), now),
            "timestamp is in the future (check is due now)"
        );
    }

    #[test]
    fn other_sessions_are_informational_never_a_failure() {
        let none = super::other_sessions_check(&[]);
        assert_eq!(none.ok, Some(true));
        assert_eq!(none.detail, "none");

        let some = super::other_sessions_check(&[111, 222]);
        assert_eq!(some.ok, None, "concurrent sessions must not fail doctor");
        assert!(some.detail.contains("2 other"), "{}", some.detail);
        assert!(some.detail.contains("111, 222"), "{}", some.detail);
    }

    #[test]
    fn scheduled_update_check_is_healthy() {
        use crate::update::AutoUpdateSkipReason;
        assert_eq!(
            auto_update_check(Some(AutoUpdateSkipReason::Throttled)).ok,
            Some(true)
        );
        assert_eq!(
            auto_update_check(Some(AutoUpdateSkipReason::DisabledByEnv)).ok,
            Some(false)
        );
    }
    #[test]
    fn stale_mcp_command_flags_missing_paths_only() {
        assert_eq!(stale_mcp_command("npx"), None);
        assert_eq!(stale_mcp_command(""), None);
        assert_eq!(
            stale_mcp_command("/nonexistent/store-app/node_repl.exe"),
            Some("/nonexistent/store-app/node_repl.exe")
        );
        let exe = std::env::current_exe().unwrap();
        assert_eq!(stale_mcp_command(&exe.to_string_lossy()), None);
        assert_eq!(mcp_stale_check(Vec::new()).ok, Some(true));
        assert_eq!(
            mcp_stale_check(vec!["node_repl (/gone/node_repl.exe)".to_string()]).ok,
            Some(false)
        );
    }
}
