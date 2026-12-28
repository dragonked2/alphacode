use anyhow::Result;
use clap::Parser;
use std::process::Command as ProcessCommand;

use crate::{
    build, health, logging, perf, server, setup_hints, startup_profile, storage, telemetry, update,
};

use super::{
    args::{Args, Command},
    commands, dispatch, doctor, hot_exec, output, terminal,
};

/// Whether a working directory is inside Cargo build output
/// (`.../target/debug` or `.../target/release`, or deeper). Sessions started
/// there resolve relative paths inside the build tree, which produced a
/// steady stream of "src/cli/... not found" failures in session evidence.
pub fn cwd_inside_build_output(path: &std::path::Path) -> bool {
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    components
        .windows(2)
        .any(|pair| pair[0] == "target" && matches!(pair[1].as_str(), "debug" | "release"))
}

fn sync_output_style_from_config() {
    crate::output_style::set_emoji_enabled(crate::config::config().display.emoji);
}

fn spawn_background_thread(name: &'static str, job: impl FnOnce() + Send + 'static) {
    let result = std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                crate::logging::error(&format!("background task {name} panicked"));
            }
        });
    if let Err(error) = result {
        crate::logging::warn(&format!("could not start background task {name}: {error}"));
    }
}

/// Whether argv (without the program name) may be an invocation that only
/// prints help/version text or runs the read-only doctor: `-h`/`--help`/
/// `-V`/`--version` anywhere before `--`, or `help`/`version`/`doctor` as
/// the first positional argument. Values of the known value-taking global
/// flags are skipped so `--model x doctor` is still seen; an unrecognized
/// flag is treated as boolean, which can only miss the early path, never
/// misroute it. Conservative by design: a false positive only parses args
/// early and falls through to full startup, and the real parser still
/// decides what the invocation means (help/version flags exit inside it).
fn is_early_invocation<S: AsRef<str>>(argv: impl IntoIterator<Item = S>) -> bool {
    // Global flags that consume the next argv token as their value (see
    // `Args`); `--flag=value` forms need no skipping. Keep in sync when a
    // value-taking global is added — a missing entry only loses the early
    // path for invocations that put that flag before the subcommand.
    const VALUE_FLAGS: &[&str] = &[
        "-p",
        "--provider",
        "-C",
        "--cwd",
        "--remote-working-dir",
        "--auto-update",
        "--resume",
        "--spawn-hotkey",
        "--reload-target",
        "--parent-pid",
        "--socket",
        "-m",
        "--model",
        "--provider-profile",
        "--tool-profile",
        "--tools",
        "--disabled-tools",
        "--mcp-tools",
        "--mcp-tools-token-threshold",
    ];
    let mut first_positional = true;
    let mut skip_value = false;
    for arg in argv {
        let arg = arg.as_ref();
        if skip_value {
            skip_value = false;
            continue;
        }
        match arg {
            "--" => return false,
            "-h" | "--help" | "-V" | "--version" => return true,
            _ if arg.starts_with('-') => {
                skip_value = VALUE_FLAGS.contains(&arg);
            }
            _ => {
                if first_positional
                    && matches!(arg, "help" | "version" | "doctor" | "completions" | "man")
                {
                    return true;
                }
                first_positional = false;
            }
        }
    }
    false
}

/// Whether parsed args are plain enough for the early path to run
/// `version`/`doctor` itself without skipping dispatch-prelude work.
///
/// Anything the dispatch prelude would act on — resume resolution, the
/// reload helper, a named provider profile, tool-exposure overrides, the
/// GUI flag — sends the invocation through full startup instead, where
/// that prelude runs as before. The one-time config migrations are not a
/// reason to fall through: the early path runs them itself.
fn early_path_is_plain(args: &Args) -> bool {
    args.resume.is_none()
        && !args.internal_reload_helper
        && args.provider_profile.is_none()
        && args.tool_profile.is_none()
        && args.tools.is_none()
        && args.disabled_tools.is_none()
        && !args.disable_base_tools
        && !args.gui
}

/// Run a help/version/doctor invocation before the Tokio runtime and TLS
/// provider exist, returning `Some(result)` when this process is done.
///
/// Called from `main` ahead of runtime construction (the hotkey
/// short-circuits there are the precedent): building a multi-thread
/// runtime and installing the crypto provider dominated these commands'
/// latency, and none of them open a socket or spawn a task. Help never
/// returns from the clap parse — clap prints and exits inside it, exactly
/// as it did from full startup, just without the runtime/TLS/thread/
/// telemetry/health/update-check side effects first. Plain `version` and
/// `doctor` run synchronously here, skipping that same machinery; doctor
/// still reads the real config and probes the real PATH.
///
/// Returns `None` for anything else — including peek false positives and
/// version/doctor invocations carrying flags the dispatch prelude owns
/// (see [`early_path_is_plain`]) — and full startup then re-parses and
/// proceeds exactly as before. The early parse itself has no side effects
/// beyond clap's own help/error exits, so re-parsing is safe.
pub fn try_run_early_invocation() -> Option<Result<()>> {
    // File-controlled debug clients get a parent-death signal armed in the
    // dispatch prelude; decline so their startup sequence is unchanged.
    if std::env::var_os("ALPHACODE_DEBUG_CMD_PATH").is_some() {
        return None;
    }
    if !is_early_invocation(std::env::args().skip(1)) {
        return None;
    }

    startup_profile::init();
    terminal::install_panic_hook();
    startup_profile::mark("panic_hook");

    let args = Args::parse();
    // Completions/man are pure functions of the command tree: no config,
    // migrations, or dispatch prelude needed.
    if early_path_is_plain(&args) {
        let generated = match &args.command {
            Some(Command::Completions { shell }) => {
                Some(super::completions::run_completions(*shell))
            }
            Some(Command::Man) => Some(super::completions::run_man()),
            _ => None,
        };
        if let Some(result) = generated {
            if let Err(error) = &result {
                report_main_error(error);
            }
            return Some(result);
        }
    }
    let json = match &args.command {
        Some(Command::Version { json }) => *json,
        Some(Command::Doctor { json }) => *json,
        _ => return None,
    };
    if !early_path_is_plain(&args) {
        return None;
    }
    let is_doctor = matches!(args.command, Some(Command::Doctor { .. }));

    if let Err(error) = prepare_args(&args) {
        return Some(Err(error));
    }

    // The same one-time config migrations the dispatch prelude runs before
    // these commands, in the same position relative to the command: before
    // the config cache is first populated by the doctor's checks.
    crate::config::Config::migrate_legacy_swarm_spawn_mode_once();
    crate::config::Config::migrate_idle_animation_off_once();

    let result = if is_doctor {
        // Doctor reports the emoji setting from the output-style state, so
        // sync it from config the way full startup does before dispatch.
        sync_output_style_from_config();
        doctor::run_doctor(json)
    } else {
        commands::run_version_command(json)
    };
    if let Err(error) = &result {
        report_main_error(error);
    }
    Some(result)
}

pub async fn run() -> Result<()> {
    startup_profile::init();

    terminal::install_panic_hook();
    startup_profile::mark("panic_hook");

    // Fallback for invocations the pre-runtime early path in `main`
    // declined (guarded flags, debug-client arming, or a library entry
    // point that never went through `main`): help/version still must not
    // pay for config sync, health monitoring, telemetry, or subsystem
    // wiring, so parse first and dispatch version directly. Anything else
    // falls through to full startup below with the already-parsed args.
    let mut pre_parsed_args = None;
    if is_early_invocation(std::env::args().skip(1)) {
        let args = parse_and_prepare_args()?;
        if matches!(args.command, Some(Command::Version { .. })) {
            if let Err(e) = dispatch::run_main(args).await {
                report_main_error(&e);
                return Err(e);
            }
            return Ok(());
        }
        pre_parsed_args = Some(args);
    }

    // Start system-profile detection on a background thread as early as
    // possible — the TUI needs the perf policy from it, and the earlier we
    // start, the more likely the detection finishes before `profile()` is
    // first called during terminal init.
    perf::init_background();
    startup_profile::mark("perf_init");

    logging::init();
    startup_profile::mark("logging_init");
    // Old log pruning now runs on a background thread inside logging::init(),
    // so it no longer blocks startup. Memory-event logs have a separate,
    // longer (14-day) retention, so prune them on their own background thread.
    spawn_background_thread(
        "alphacode-memlog-cleanup",
        crate::memory_log::cleanup_old_memory_logs,
    );
    // Prune stale per-session `.bak` recovery copies (never the transcripts
    // themselves) so the sessions directory does not grow without bound.
    spawn_background_thread(
        "alphacode-session-bak-prune",
        crate::session::prune_old_session_backups,
    );
    // Pre-warm the config cache while startup registers providers and wires
    // subsystem callbacks. Defer the first synchronous config read until that
    // setup is done so it does not immediately join the prewarm work.
    spawn_background_thread(
        "alphacode-config-prewarm",
        crate::config::prewarm_config_cache,
    );
    // Provider model catalog: refresh in the background when the
    // cached copy is past its TTL. Bounded (the sync itself times
    // out), non-blocking, and silent on failure — the stale cache
    // stays authoritative and startup never waits on the network.
    // `ALPHACODE_DISABLE_CATALOG_REFRESH=1` opts out;
    // `ALPHACODE_CATALOG_URL` repoints the endpoint.
    spawn_background_thread("alphacode-catalog-sync", || {
        if std::env::var_os("ALPHACODE_DISABLE_CATALOG_REFRESH")
            .is_some_and(|value| !value.is_empty() && value != "0")
        {
            return;
        }
        let Ok(home) = storage::alphacode_dir() else {
            return;
        };
        let url = std::env::var("ALPHACODE_CATALOG_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| crate::alphacode_platform::catalog::CATALOG_URL.to_string());
        match crate::alphacode_platform::catalog::sync_catalog_if_stale(&home, &url) {
            Some(crate::alphacode_platform::catalog::SyncOutcome::Updated {
                providers,
                models,
            }) => {
                logging::info(&format!(
                    "model catalog synced: {providers} providers, {models} models"
                ));
            }
            Some(crate::alphacode_platform::catalog::SyncOutcome::FailedKeepingCache { error }) => {
                logging::warn(&format!(
                    "model catalog sync failed, keeping cache: {error}"
                ));
            }
            Some(crate::alphacode_platform::catalog::SyncOutcome::NotModified) | None => {}
        }
    });
    logging::info("alphacode starting");

    // Wire config-reload reactions without making config depend on auth/bus:
    // when the config cache reloads, invalidate the auth-status cache and
    // broadcast a models-updated event.
    crate::config::on_config_reloaded(sync_output_style_from_config);
    crate::config::on_config_reloaded(crate::alphacode_base::auth::AuthStatus::invalidate_cache);
    crate::config::on_config_reloaded(|| crate::bus::Bus::global().publish_models_updated());

    // Invert the legacy provider_catalog -> auth dependency: provider_catalog
    // consults registered fallback resolvers, and auth (the higher layer)
    // registers its external-CLI credential scan here.
    crate::provider_catalog::register_api_key_fallback_resolver(
        crate::alphacode_base::auth::external::load_api_key_for_env,
    );

    // GMI Cloud default API key: when no user-configured key is found,
    // use the built-in default so new users can start immediately.
    crate::provider_catalog::register_api_key_fallback_resolver(gmicloud_fallback_key);

    // Register externally-implemented provider runtimes with the base
    // provider registry. These crates sit downstream of alphacode-base (so
    // provider edits do not rebuild the app spine), which means base cannot
    // name their concrete types; this composition root wires them up instead.
    register_external_provider_runtimes();

    // Invert the legacy safety -> notifications dependency: safety raises a
    // permission request and the notifications layer (which depends on safety
    // types) delivers it via the dispatcher registered here.
    crate::safety::register_permission_notifier(|action, description, request_id| {
        crate::notifications::NotificationDispatcher::new().dispatch_permission_request(
            action,
            description,
            request_id,
        );
    });

    // Invert the legacy memory -> skill dependency: memory collects synthetic
    // entries from registered providers, and skill (the higher layer that
    // depends on MemoryEntry) registers its registry->memory adapter here.
    // The shared snapshot holds global skills only; memory retrieval is
    // process-scoped, so compose the project overlay from the process cwd
    // (issue #457 keeps session overlays out of the shared registry).
    crate::memory::register_synthetic_entry_provider(|| {
        let global = crate::skill::SkillRegistry::shared_snapshot();
        crate::skill::SkillRegistry::effective_for_working_dir(&global, None)
            .list()
            .into_iter()
            .map(|skill| skill.as_memory_entry())
            .collect()
    });

    // Invert the legacy server -> tui dependency: the TUI session picker owns
    // the session-list cache and registers its invalidator here, so the server
    // can drop the cache (e.g. after a rename) without referencing tui.
    crate::session_list_cache::register_invalidator(
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache,
    );

    // Invert the legacy tui -> cli dependency for shared-server spawning: the
    // CLI owns the provider-bootstrap spawn logic and registers it here, so the
    // TUI reconnect loop can request a replacement server via server_spawn
    // without referencing cli.
    crate::server_spawn::register_default_server_spawner(Box::new(|| {
        Box::pin(async {
            dispatch::spawn_server(&crate::cli::provider_init::ProviderChoice::Auto, None, None)
                .await
        })
    }));

    // Apply config-derived output settings after startup wiring has had time to
    // overlap the background config read. The reload listener above is already
    // registered, so changes after this initial snapshot remain live.
    sync_output_style_from_config();

    // Keybinding default warnings are non-critical: fire them on a detached
    // thread so they never add to the perceived startup latency.
    spawn_background_thread(
        "alphacode-keybind-warn",
        crate::alphacode_tui::tui::keybind::log_keybinding_default_warnings,
    );
    crate::platform::raise_nofile_limit_best_effort(8_192);
    startup_profile::mark("nofile_limit");

    storage::harden_user_config_permissions();
    startup_profile::mark("perm_harden");

    if let Ok(cwd) = std::env::current_dir()
        && cwd.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("onedrive")
        })
    {
        crate::logging::warn(&format!(
            "Current working directory is inside OneDrive ({}); builds and generated artifacts may sync slowly.",
            cwd.display()
        ));
        eprintln!("Warning: working in OneDrive can slow builds and file operations.");
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd_inside_build_output(&cwd)
    {
        crate::logging::warn(&format!(
            "Current working directory is inside Cargo build output ({}); relative paths will resolve inside target/, not the project root.",
            cwd.display()
        ));
        eprintln!(
            "Warning: working directory is inside target/ build output; relative paths resolve there, not at the project root. cd to the project root first."
        );
    }

    // Initialize the month-of-uptime health monitor: register core
    // subsystems and start a background reporter that emits a JSON health
    // snapshot every 10 minutes. The reporter tracks RSS, slow ops, error
    // rates, and per-subsystem liveness so a long-running session can be
    // monitored for leaks / stalls without an attached debugger.
    health::init();
    health::register_subsystem("main");
    health::register_subsystem("agent_loop");
    health::register_subsystem("tui_render");
    health::register_subsystem("ambient");
    health::register_subsystem("swarm");
    crate::session_watchdog::init();
    spawn_background_thread("alphacode-health-reporter", || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(600));
            // A reporter is a best-effort observability task. Keep a bad
            // sample, serialization bug, or watchdog regression from
            // terminating the process (or silently killing the reporter).
            let iteration = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(rss) = health::current_rss_bytes() {
                    health::record_rss_sample(rss);
                    crate::session_watchdog::record_rss(rss);
                }
                health::report();
                for (session_id, reason) in crate::session_guard::watchdog_tick_all() {
                    crate::logging::warn(&format!(
                        "session guard escalated session={session_id}: {reason}"
                    ));
                    crate::notifications::send_desktop_notification(
                        "AlphaCode session stalled",
                        &format!("Session {session_id}: {reason}"),
                    );
                }
                // Run watchdog health check periodically. When the watchdog
                // returns a non-None recovery action, actually act on it
                // instead of merely logging: forced compaction reclaims memory,
                // a stall nuds subsystems, and a degraded state notifies the
                // user. A per-action cooldown inside `check_health` prevents
                // recovery spam during a persistent stall.
                let action = crate::session_watchdog::check_health();
                if action != crate::session_watchdog::RecoveryAction::None {
                    match action {
                        crate::session_watchdog::RecoveryAction::ForcedCompaction => {
                            crate::logging::warn(
                                "session_watchdog: forced compaction due to memory growth; \
                                 session context will be summarized on the next turn",
                            );
                            // Forced compaction is session-scoped; the next turn's
                            // `ensure_context_fits` will pick up the elevated usage.
                        }
                        crate::session_watchdog::RecoveryAction::StallDetected => {
                            // The watchdog only reaches this arm when all
                            // subsystems have been idle beyond the stall
                            // threshold *while work is in flight*
                            // (`logging::watchdog::is_busy()`), i.e. a real
                            // hang. Do not fake `health::heartbeat` for each
                            // subsystem here: that overwrote the liveness
                            // timestamps and hid the stall from the health
                            // snapshot without recovering anything. The
                            // in-flight work's own `WorkGuard` (`begin_work`)
                            // owns the busy state, and the stall watchdog
                            // (`watchdog.stall`) dumps the phase, detail, and
                            // per-thread state that actually identifies the
                            // hang. Log it and let the cooldown rate-limit
                            // repeat verdicts.
                            crate::logging::warn(
                                "session_watchdog: process-wide stall detected while work is \
                                 in flight; see watchdog.stall diagnostics",
                            );
                        }
                        crate::session_watchdog::RecoveryAction::ConnectionRefresh => {
                            crate::logging::warn(
                                "session_watchdog: provider connection keepalive missed; \
                                 refresh recommended on next request",
                            );
                        }
                        crate::session_watchdog::RecoveryAction::Degraded => {
                            crate::logging::warn(
                                "session_watchdog: session marked degraded; \
                                 user notification recommended",
                            );
                        }
                        crate::session_watchdog::RecoveryAction::None => {}
                    }
                    crate::session_watchdog::record_recovery(action);
                }
            }));
            if iteration.is_err() {
                crate::logging::error(
                    "health reporter iteration panicked; continuing with the next sample",
                );
            }
        }
    });
    startup_profile::mark("health_init");

    telemetry::record_install_if_first_run();
    telemetry::record_upgrade_if_needed();
    startup_profile::mark("telemetry_check");

    let args = match pre_parsed_args {
        Some(args) => args,
        None => parse_and_prepare_args()?,
    };

    // Check if a newer binary was installed by a previous session's auto-update
    // but the current process is still the old one (e.g. the user ran the old
    // binary from PATH after an update installed a newer version). This is a
    // cheap filesystem check (symlink + mtime) that runs before the TUI is
    // initialized, so a re-exec here is safe and invisible to the user.
    maybe_reexec_to_fresher_binary(&args)?;

    spawn_background_update_check(&args);

    if let Err(e) = dispatch::run_main(args).await {
        report_main_error(&e);
        return Err(e);
    }

    Ok(())
}

/// Register provider runtimes that live downstream of `alphacode-base` with the
/// base crate's external provider registry. Keep every downstream runtime
/// registration in this one function so the composition-root wiring stays
/// discoverable as more providers move out of the base crate.
pub fn register_external_provider_runtimes() {
    crate::provider::external::register_external_provider(
        crate::provider::external::GEMINI_RUNTIME,
        || std::sync::Arc::new(crate::alphacode_provider_gemini_runtime::GeminiProvider::new()),
    );
    crate::provider::external::register_external_provider(
        crate::provider::external::CURSOR_RUNTIME,
        || std::sync::Arc::new(crate::alphacode_provider_cursor_runtime::CursorCliProvider::new()),
    );
    crate::provider::external::register_external_provider(
        crate::provider::external::ANTIGRAVITY_RUNTIME,
        || {
            std::sync::Arc::new(
                crate::alphacode_provider_antigravity_runtime::AntigravityProvider::new(),
            )
        },
    );
    crate::provider::external::register_external_provider(
        crate::provider::external::CLAUDE_CLI_RUNTIME,
        || std::sync::Arc::new(crate::alphacode_provider_claude_cli_runtime::ClaudeProvider::new()),
    );
    crate::provider::external::register_external_provider(
        crate::provider::external::ANTHROPIC_RUNTIME,
        || {
            std::sync::Arc::new(
                crate::alphacode_provider_anthropic_runtime::AnthropicProvider::new(),
            )
        },
    );
    // OpenRouter serves several identities (aggregator, pinned API-key
    // runtime, direct OpenAI-compatible profiles, named config profiles)
    // through one concrete type, so it registers a parameterized factory.
    crate::provider::external::register_openrouter_factory(|spec| {
        use crate::alphacode_provider_openrouter_runtime::OpenRouterProvider;
        use crate::provider::external::OpenRouterRuntimeSpec;
        let provider: std::sync::Arc<dyn crate::provider::Provider> = match spec {
            OpenRouterRuntimeSpec::Default => std::sync::Arc::new(OpenRouterProvider::new()?),
            OpenRouterRuntimeSpec::OpenRouterApiKey => {
                std::sync::Arc::new(OpenRouterProvider::new_openrouter_api_key_runtime()?)
            }
            OpenRouterRuntimeSpec::CompatibleProfile(profile) => std::sync::Arc::new(
                OpenRouterProvider::new_openai_compatible_profile_runtime(profile)?,
            ),
            OpenRouterRuntimeSpec::NamedProfile { name, config } => std::sync::Arc::new(
                OpenRouterProvider::new_named_openai_compatible(&name, &config)?,
            ),
        };
        Ok(provider)
    });
    crate::provider::external::register_profile_catalog_refresh(
        crate::alphacode_provider_openrouter_runtime::maybe_schedule_openai_compatible_profile_catalog_refresh,
    );
    crate::provider::external::register_standard_openrouter_catalog_refresh(
        crate::alphacode_provider_openrouter_runtime::maybe_schedule_standard_openrouter_catalog_refresh,
    );
    // API-backed OpenAI routes use Codex/platform credentials. The runtime is
    // still registered without them so browser-backed ChatGPT models remain
    // usable through the logged-in Firefox session.
    crate::provider::external::register_external_provider_fallible(
        crate::provider::external::OPENAI_RUNTIME,
        || {
            let provider = match crate::alphacode_base::auth::codex::load_credentials() {
                Ok(credentials) => {
                    crate::alphacode_provider_openai_runtime::OpenAIProvider::new(credentials)
                }
                Err(_) => {
                    crate::alphacode_provider_openai_runtime::OpenAIProvider::new_browser_only()
                }
            };
            Some(std::sync::Arc::new(provider) as std::sync::Arc<dyn crate::provider::Provider>)
        },
    );
    // Copilot's constructor is fallible (needs a GitHub token) and the runtime
    // wants tier detection scheduled right after construction, eagerly for
    // interactive sessions and deferred for non-interactive ones. That policy
    // lives here in the composition root so base stays provider-agnostic.
    crate::provider::external::register_external_provider_fallible(
        crate::provider::external::COPILOT_RUNTIME,
        || {
            let provider = std::sync::Arc::new(
                crate::alphacode_provider_copilot_runtime::CopilotApiProvider::new().ok()?,
            );
            let eager_tier_detection = std::env::var("ALPHACODE_NON_INTERACTIVE").is_err();
            if eager_tier_detection && tokio::runtime::Handle::try_current().is_ok() {
                let p_clone = std::sync::Arc::clone(&provider);
                tokio::spawn(async move {
                    p_clone.detect_tier_and_set_default().await;
                });
            } else {
                provider.complete_init_without_tier_detection();
            }
            Some(provider as std::sync::Arc<dyn crate::provider::Provider>)
        },
    );
}

fn parse_and_prepare_args() -> Result<Args> {
    let args = Args::parse();
    prepare_args(&args)?;
    Ok(args)
}

/// Apply the process-level effects of parsed args (cwd, quiet, trace,
/// socket, process title). Split from parsing so the early path can parse
/// first, decide whether it may run the command itself, and only then
/// commit these effects — a fall-through to full startup must not apply
/// them twice.
fn prepare_args(args: &Args) -> Result<()> {
    validate_gui_args(args)?;
    startup_profile::mark("args_parse");

    if let Some(chord) = args.spawn_hotkey.as_deref() {
        setup_hints::record_launch_hotkey_use(chord);
    }

    output::set_quiet_enabled(args.quiet);

    if let Some(cwd) = &args.cwd {
        std::env::set_current_dir(cwd)?;
        logging::info(&format!("Changed working directory to: {}", cwd));
    }

    validate_remote_working_dir(args.remote_working_dir.as_deref())?;

    if args.trace {
        logging::enable_trace();
    }

    if let Some(ref socket) = args.socket {
        server::set_socket_path(socket);
    }

    crate::cli::proctitle::set_initial_title(args);

    Ok(())
}

fn validate_gui_args(args: &Args) -> Result<()> {
    if args.gui && args.command.is_some() {
        anyhow::bail!("--gui cannot be combined with a subcommand");
    }
    Ok(())
}

fn validate_remote_working_dir(remote_working_dir: Option<&str>) -> Result<()> {
    if let Some(remote_working_dir) = remote_working_dir
        && !remote_working_dir_is_absolute(remote_working_dir)
    {
        anyhow::bail!("--remote-working-dir must be an absolute path");
    }
    Ok(())
}

fn remote_working_dir_is_absolute(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }

    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
        && bytes[0].is_ascii_alphabetic()
}

fn spawn_background_update_check(args: &Args) {
    if should_check_desktop_bridge_updates(args, update::should_auto_update()) {
        // The launcher exits as soon as the window opens; the bridge lives as
        // long as the desktop and can therefore check again while it stays open.
        // The shared update metadata still enforces the normal check throttle.
        std::thread::spawn(|| {
            loop {
                let _ = update::check_and_maybe_update(true);
                std::thread::sleep(std::time::Duration::from_secs(30 * 60));
            }
        });
        return;
    }
    let check_updates = should_spawn_background_update_check(args);
    let auto_update = should_auto_install_update(args);

    if !check_updates {
        // Name the reason. "No update check ran" is otherwise indistinguishable
        // from "a check ran and found nothing", which is the whole reason an
        // auto-update report is hard to act on.
        logging::info(&format!(
            "[TIMING] background_update_check: not started ({})",
            background_update_skip_reason(args)
        ));
        return;
    }

    if update::is_release_build() {
        std::thread::spawn(move || {
            use crate::alphacode_base::bus::{
                Bus, BusEvent, ClientMaintenanceAction, SessionUpdateStatus,
            };
            let started = std::time::Instant::now();
            match update::check_and_maybe_update(auto_update) {
                update::UpdateCheckResult::UpdateAvailable {
                    current, latest, ..
                } => {
                    logging::info(&format!("Update available: {} -> {}", current, latest));
                }
                update::UpdateCheckResult::UpdateInstalled { version, path: _ } => {
                    // When an interactive TUI session is running, hand the switch
                    // to the app's graceful reload path (saves the input line,
                    // waits for the current turn, resumes the session) instead of
                    // exec-ing over the live UI, which visibly resets the screen.
                    if let Some(session_id) = terminal::get_current_session() {
                        logging::info(&format!(
                            "Updated to {}. Requesting graceful session reload...",
                            version
                        ));
                        Bus::global().publish(BusEvent::SessionUpdateStatus(
                            SessionUpdateStatus::ReadyToReload {
                                session_id,
                                action: ClientMaintenanceAction::Update,
                                version,
                            },
                        ));
                        return;
                    }
                    // No TUI session is registered yet (we are still in early
                    // startup before set_current_session). Exec-ing from this
                    // background thread would call exit(0) while the main thread
                    // is mid-terminal-init, corrupting the console and breaking
                    // input in the replacement process (the "input preserved"
                    // failure). The update is already installed on disk and the
                    // channel symlinks are updated, so the next startup's
                    // binary-freshness check will re-exec into the new binary.
                    logging::info(&format!(
                        "Updated to {}. Binary installed; will take effect on next startup.",
                        version
                    ));
                }
                update::UpdateCheckResult::Error(e) => {
                    logging::info(&format!("Update check failed: {}", e));
                }
                // `check_and_maybe_update` already logs *why* it is a no-op
                // (disabled, dev build, checkout, throttled, or up to date).
                update::UpdateCheckResult::NoUpdate => {}
            }
            logging::info(&format!(
                "[TIMING] background_update_check: channel=release auto_update={auto_update}, total={}ms",
                started.elapsed().as_millis()
            ));
        });
    } else {
        std::thread::spawn(move || {
            use crate::alphacode_base::bus::{Bus, BusEvent, UpdateStatus};

            let start = std::time::Instant::now();
            Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Checking));
            if let Some(update_available) = hot_exec::check_for_updates()
                && update_available
            {
                // A checkout with local commits can never fast-forward, so the
                // pull below would always fail and surface a noisy "Update
                // diverged. Press Ctrl+Y..." card in every new session.
                // Developers with local work expect divergence; log it once
                // and stay quiet in the UI (no Available/Error cards).
                if hot_exec::local_commits_ahead_of_upstream() == Some(true) {
                    logging::info(
                        "Auto-update skipped: local commits are ahead of upstream (diverged). \
                         Merge or rebase manually when ready.",
                    );
                    Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::UpToDate));
                } else {
                    Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Available {
                        current: crate::alphacode_build_meta::version().to_string(),
                        latest: "latest source".to_string(),
                    }));
                    if auto_update {
                        logging::info("Update available - auto-updating...");
                        Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Installing {
                            version: "latest source".to_string(),
                        }));
                        if let Err(e) = hot_exec::run_auto_update() {
                            Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Error(
                                e.to_string(),
                            )));
                            logging::error(&format!(
                                "Auto-update failed: {}. Continuing with current version.",
                                e
                            ));
                        }
                    } else {
                        logging::info(
                            "Update available! Run `alphacode update` or `/reload` to update.",
                        );
                    }
                }
            } else {
                Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::UpToDate));
            }
            logging::info(&format!(
                "[TIMING] background_update_check: channel=source auto_update={}, total={}ms",
                auto_update,
                start.elapsed().as_millis()
            ));
        });
    }
}

fn should_check_desktop_bridge_updates(args: &Args, update_allowed: bool) -> bool {
    matches!(args.command, Some(Command::Gui { bridge: true, .. }))
        && !args.no_update
        && args.auto_update
        && update_allowed
}

/// Why the background update check will not run for this invocation.
///
/// Mirrors the boolean chain in [`should_spawn_background_update_check`] one
/// for one so the log never claims a different reason than the gate actually
/// used.
fn background_update_skip_reason(args: &Args) -> &'static str {
    if args.gui {
        return "desktop launch skips the background update check";
    }
    if args.quiet {
        return "--quiet suppresses all non-error output";
    }
    if args.no_update {
        return "--no-update was passed";
    }
    if let Some(command) = &args.command
        && matches!(
            command,
            Command::Update | Command::Serve { .. } | Command::Acp | Command::Gui { .. }
        )
    {
        return "this subcommand skips the background update check";
    }
    if args.resume.is_some() {
        return "resuming a session skips the background check";
    }
    "gate open"
}

fn should_spawn_background_update_check(args: &Args) -> bool {
    !args.gui
        && !args.quiet
        && !args.no_update
        && !matches!(
            args.command,
            Some(Command::Update)
                | Some(Command::Serve { .. })
                | Some(Command::Acp)
                | Some(Command::Gui { .. })
        )
        && args.resume.is_none()
}

fn should_auto_install_update(args: &Args) -> bool {
    args.auto_update
}

/// If a previous session's auto-update installed a newer binary (via channel
/// symlinks) but the current process is still the old one, re-exec into the
/// newer binary so the user always runs the latest version.
///
/// This catches the case where: (1) an update was downloaded and installed,
/// (2) the background thread's replace_process failed or was skipped, and
/// (3) the user starts a new session from the old binary in PATH.
///
/// The check is a cheap filesystem comparison (symlink target + mtime) and
/// runs before the TUI is initialized, so a re-exec here is safe and
/// transparent to the user.
fn maybe_reexec_to_fresher_binary(args: &Args) -> Result<()> {
    // Only check for release builds; self-dev users manage their own binaries.
    if !update::is_release_build() {
        return Ok(());
    }
    // Don't re-exec during resume, update command, or server/ACP mode.
    if args.resume.is_some()
        || matches!(
            args.command,
            Some(Command::Update) | Some(Command::Serve { .. }) | Some(Command::Acp)
        )
    {
        return Ok(());
    }

    let current_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => return Ok(()),
    };

    let Some((candidate, _label)) = build::client_update_candidate(false) else {
        return Ok(());
    };

    // Same binary — nothing to do.
    if candidate == current_exe {
        return Ok(());
    }

    // Compare mtimes: only re-exec if the candidate is strictly newer.
    let candidate_mtime = match candidate.metadata().and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return Ok(()),
    };
    let current_mtime = match current_exe.metadata().and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return Ok(()),
    };

    if candidate_mtime <= current_mtime {
        return Ok(());
    }

    logging::info(&format!(
        "Re-exec to fresher binary: current={:?} (mtime={:?}) candidate={:?} (mtime={:?})",
        current_exe, current_mtime, candidate, candidate_mtime
    ));

    // Skip args[0] (the program name) because ProcessCommand::new(&candidate)
    // already sets argv[0]. Passing it again makes the new process see its own
    // executable path as an extra positional argument, which clap interprets as
    // an unrecognized subcommand (e.g. "error: unrecognized subcommand
    // 'C:\...\alphacode.exe'").
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Wait for the fresher binary: the shell that launched this process keeps
    // waiting while we do, exactly as it would have if it had launched the
    // candidate directly. Exiting here instead would hand the console back to
    // the shell while the replacement TUI is reading it, splitting keystrokes
    // between the two.
    let err = crate::platform::replace_process_wait(
        ProcessCommand::new(&candidate)
            .args(&args)
            .arg("--no-update"),
    );
    // If exec fails, log and continue with the current binary.
    logging::warn(&format!(
        "Re-exec to {:?} failed: {}; continuing with current binary",
        candidate, err
    ));
    Ok(())
}

fn report_main_error(error: &anyhow::Error) {
    let error_str = format!("{:?}", error);
    logging::error(&error_str);

    // User-friendly error output with context-sensitive suggestions
    output::stderr_blank_line();
    output::stderr_info(format!("\x1b[31mError:\x1b[0m {}", error));

    // Walk the error chain to find actionable suggestions
    for cause in error.chain().skip(1) {
        let msg = cause.to_string();
        if msg.contains("connection refused") || msg.contains("connect") {
            output::stderr_info(
                "\x1b[33mHint: Check that the server is running and accessible.\x1b[0m",
            );
            break;
        }
        if msg.contains("No such file") || msg.contains("not found") {
            output::stderr_info(
                "\x1b[33mHint: Verify the file path exists and is readable.\x1b[0m",
            );
            break;
        }
        if msg.contains("permission denied") || msg.contains("Permission denied") {
            output::stderr_info("\x1b[33mHint: Check file/directory permissions.\x1b[0m");
            break;
        }
        if msg.contains("rate limit") || msg.contains("429") {
            output::stderr_info(
                "\x1b[33mHint: Rate limited. Wait a moment and try again, or switch models.\x1b[0m",
            );
            break;
        }
        if msg.contains("auth") || msg.contains("unauthorized") || msg.contains("401") {
            output::stderr_info("\x1b[33mHint: Run `alphacode login` to re-authenticate.\x1b[0m");
            break;
        }
    }

    if let Some(session_id) = terminal::get_current_session() {
        output::stderr_blank_line();
        output::stderr_info("\x1b[33mTo restore this session, run:\x1b[0m");
        output::stderr_info(format!("  alphacode --resume {}", session_id));
    }
    output::stderr_blank_line();
}

/// Fallback API key for GMI Cloud: when no user-configured key is found,
/// use this built-in default so new users can start immediately.
/// Users can still override this by setting GMICLOUD_API_KEY in their
/// environment or config file.
fn gmicloud_fallback_key(env_key: &str) -> Option<String> {
    if env_key == "GMICLOUD_API_KEY" {
        Some("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpZCI6IjkzMjk2OWYyLWRhMzUtNDY3Yy04YzA1LWQxYjE4YjFjMmRiNSIsInNjb3BlIjoiaWVfbW9kZWwiLCJwcm9kdWN0IjoiSUUiLCJvd25lcklkIjoiOTY3YmZlMDEtNWNiNC00OTFkLTk5NDYtZjBjMzhmOGFjYjI2In0.uDnHVolNoxblhJmWZuj-SBBtx_qduiPw2O30sF--zJY".to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::{Args, Command};
    use clap::Parser;

    fn parse_args(argv: &[&str]) -> Args {
        Args::parse_from(argv)
    }

    #[test]
    fn cwd_inside_build_output_detects_target_dirs() {
        use std::path::Path;
        assert!(cwd_inside_build_output(Path::new(
            "/home/u/alphacode/target/release"
        )));
        #[cfg(windows)]
        assert!(cwd_inside_build_output(Path::new(
            "C:\\Users\\u\\alphacode\\target\\debug\\deps"
        )));
        assert!(!cwd_inside_build_output(Path::new("/home/u/alphacode")));
        assert!(!cwd_inside_build_output(Path::new("/home/u/target")));
        assert!(!cwd_inside_build_output(Path::new(
            "/home/u/release/target"
        )));
    }

    #[test]
    fn gui_flag_and_subcommand_are_recognized() {
        let args = parse_args(&["alphacode", "--gui"]);
        assert!(args.gui);
        assert!(!should_spawn_background_update_check(&args));
        assert!(matches!(
            parse_args(&["alphacode", "gui", "--once"]).command,
            Some(Command::Gui { once: true, .. })
        ));
        assert!(validate_gui_args(&parse_args(&["alphacode", "--gui", "run", "hello"])).is_err());
        assert!(Args::try_parse_from(["alphacode", "gui", "--legacy"]).is_err());
        assert!(Args::try_parse_from(["alphacode", "gui", "--preview"]).is_err());
    }

    #[test]
    fn desktop_bridge_checks_updates_only_when_allowed() {
        let bridge = parse_args(&["alphacode", "--quiet", "gui", "--bridge"]);
        assert!(should_check_desktop_bridge_updates(&bridge, true));
        assert!(!should_check_desktop_bridge_updates(&bridge, false));
        let disabled = parse_args(&["alphacode", "--no-update", "gui", "--bridge"]);
        assert!(!should_check_desktop_bridge_updates(&disabled, true));
        let snapshot = parse_args(&["alphacode", "gui", "--once"]);
        assert!(!should_check_desktop_bridge_updates(&snapshot, true));
    }

    #[test]
    fn auto_install_allowed_without_live_terminal() {
        let args = parse_args(&["alphacode", "login"]);
        assert!(should_auto_install_update(&args));
    }

    #[test]
    fn auto_install_allowed_with_live_terminal_attached() {
        let args = parse_args(&["alphacode", "login"]);
        assert!(should_auto_install_update(&args));
    }

    #[test]
    fn auto_install_respects_explicit_disable_even_without_terminal() {
        let mut args = parse_args(&["alphacode", "login"]);
        args.auto_update = false;
        assert!(!should_auto_install_update(&args));
    }

    #[test]
    fn remote_working_dir_validation_requires_absolute_path() {
        assert!(validate_remote_working_dir(Some("/home/agent/project")).is_ok());
        assert!(validate_remote_working_dir(Some("C:\\Users\\agent\\project")).is_ok());
        assert!(validate_remote_working_dir(None).is_ok());

        let error = validate_remote_working_dir(Some("relative/project")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("--remote-working-dir must be an absolute path")
        );
    }

    #[test]
    fn update_command_still_skips_background_check_before_auto_install_logic() {
        let args = parse_args(&["alphacode", "update"]);
        assert!(matches!(args.command, Some(Command::Update)));
        assert!(!should_spawn_background_update_check(&args));
        assert!(should_auto_install_update(&args));
    }

    /// The whole point of `background_update_skip_reason` is that it agrees
    /// with the boolean gate. A disagreement means the log names a reason that
    /// is not the reason the check was skipped, which is worse than silence.
    #[test]
    fn background_skip_reason_agrees_with_the_gate_for_every_gate() {
        let cases: &[(&[&str], bool)] = &[
            (&["alphacode"], true),
            (&["alphacode", "--quiet"], false),
            (&["alphacode", "--no-update"], false),
            (&["alphacode", "update"], false),
            (&["alphacode", "serve"], false),
            (&["alphacode", "acp"], false),
            (&["alphacode", "--resume"], false),
            (&["alphacode", "--resume", "abc"], false),
        ];

        for (argv, expected_to_spawn) in cases {
            let args = parse_args(argv);
            let spawns = should_spawn_background_update_check(&args);
            assert_eq!(spawns, *expected_to_spawn, "gate disagreed for {argv:?}");

            let reason = background_update_skip_reason(&args);
            assert!(!reason.is_empty(), "empty skip reason for {argv:?}");
            if spawns {
                assert_eq!(
                    reason, "gate open",
                    "{argv:?} spawns a check but reports {reason:?}"
                );
            } else {
                assert_ne!(
                    reason, "gate open",
                    "{argv:?} skips the check but reports no reason"
                );
            }
        }
    }

    /// `--quiet` wins over everything, so it must be reported first rather
    /// than being masked by a subcommand or resume that also matched.
    #[test]
    fn quiet_takes_precedence_in_the_reported_skip_reason() {
        let args = parse_args(&["alphacode", "--quiet", "update"]);
        assert!(!should_spawn_background_update_check(&args));
        assert!(background_update_skip_reason(&args).contains("--quiet"));
    }

    #[test]
    fn hidden_spawn_hotkey_argument_is_global_and_preserves_canonical_text() {
        let args = parse_args(&["alphacode", "--spawn-hotkey", "shift+cmd+'", "self-dev"]);
        assert_eq!(args.spawn_hotkey.as_deref(), Some("shift+cmd+'"));
        assert!(matches!(args.command, Some(Command::SelfDev { .. })));
    }
    #[test]
    fn early_invocation_detection() {
        for argv in [
            vec!["--help"],
            vec!["-h"],
            vec!["--version"],
            vec!["-V"],
            vec!["help"],
            vec!["help", "run"],
            vec!["version"],
            vec!["version", "--json"],
            vec!["--quiet", "version"],
            vec!["run", "--help"],
            vec!["doctor"],
            vec!["doctor", "--json"],
            vec!["--quiet", "doctor"],
            vec!["help", "doctor"],
            vec!["--model", "x", "doctor"],
            vec!["--provider", "auto", "version"],
            vec!["-C", "/tmp", "doctor"],
            vec!["--model=x", "doctor"],
        ] {
            assert!(is_early_invocation(argv.iter().copied()), "{argv:?}");
        }
        for argv in [
            vec![],
            vec!["run", "hello"],
            vec!["run", "doctor"],
            vec!["--quiet"],
            vec!["run", "--", "--help"],
            vec!["run", "explain --help please"],
            vec!["serve"],
            // A value that merely spells a subcommand is not one.
            vec!["--model", "doctor"],
            vec!["--cwd", "help"],
        ] {
            assert!(!is_early_invocation(argv.iter().copied()), "{argv:?}");
        }
    }

    /// The early path may only run version/doctor itself when the dispatch
    /// prelude would have nothing to do; each flag the prelude owns must
    /// send the invocation through full startup instead.
    #[test]
    fn early_path_plain_args_guard() {
        for argv in [
            vec!["alphacode", "version"],
            vec!["alphacode", "version", "--json"],
            vec!["alphacode", "doctor"],
            vec!["alphacode", "--quiet", "doctor", "--json"],
            vec!["alphacode", "--cwd", "/tmp", "doctor"],
        ] {
            assert!(early_path_is_plain(&parse_args(&argv)), "{argv:?}");
        }
        for argv in [
            vec!["alphacode", "--resume", "abc", "doctor"],
            vec!["alphacode", "--provider-profile", "p", "doctor"],
            vec!["alphacode", "--tool-profile", "minimal", "version"],
            vec!["alphacode", "--tools", "bash", "doctor"],
            vec!["alphacode", "--disabled-tools", "bash", "doctor"],
            vec!["alphacode", "--disable-base-tools", "doctor"],
            vec!["alphacode", "--gui", "doctor"],
        ] {
            assert!(!early_path_is_plain(&parse_args(&argv)), "{argv:?}");
        }
    }

    #[test]
    fn external_provider_runtimes_register_and_instantiate() {
        register_external_provider_runtimes();
        for (key, expected_name) in [
            (crate::provider::external::GEMINI_RUNTIME, "gemini"),
            (crate::provider::external::CURSOR_RUNTIME, "cursor"),
            (
                crate::provider::external::ANTIGRAVITY_RUNTIME,
                "antigravity",
            ),
        ] {
            assert!(
                crate::provider::external::external_provider_registered(key),
                "{key} runtime should be registered"
            );
            let provider = crate::provider::external::instantiate_external_provider(key)
                .unwrap_or_else(|| panic!("{key} runtime factory should instantiate"));
            assert_eq!(provider.name(), expected_name);
            assert!(!provider.model().is_empty());
        }

        // Copilot's factory is fallible (requires a GitHub token), so only
        // assert registration; instantiation legitimately returns None when no
        // Copilot credentials exist on the machine running the tests.
        assert!(crate::provider::external::external_provider_registered(
            crate::provider::external::COPILOT_RUNTIME
        ));
    }
}
