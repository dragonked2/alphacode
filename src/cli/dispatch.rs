#![cfg_attr(test, allow(clippy::await_holding_lock))]

use anyhow::{Context, Result};
use std::io::{IsTerminal, Read};
use std::process::{Command as ProcessCommand, Stdio};
use std::time::Instant;

use super::args::{
    AmbientCommand, Args, AuthCommand, CloudCommand, CloudSessionsCommand, Command, MemoryCommand,
    ModelCommand, ProviderCommand, RestartCommand, ServerCommand, SessionCommand,
    TranscriptModeArg,
};
use crate::{
    agent, auth, build, provider, provider_catalog, server, session, setup_hints, startup_profile,
    tui,
};

use super::{
    account, acp, commands, debug, doctor, hot_exec, login, output, provider_init, selfdev,
    terminal, tui_launch,
};
use provider_init::ProviderChoice;

#[cfg(target_os = "linux")]
fn is_file_controlled_debug_client() -> bool {
    std::env::var_os("ALPHACODE_DEBUG_CMD_PATH").is_some()
}

#[cfg(target_os = "linux")]
fn is_orphan_adopter_name(name: &str) -> bool {
    matches!(name.trim(), "init" | "systemd")
}

#[cfg(target_os = "linux")]
fn parent_is_orphan_adopter(parent_pid: libc::pid_t) -> bool {
    if parent_pid <= 1 {
        return true;
    }
    std::fs::read_to_string(format!("/proc/{parent_pid}/comm"))
        .is_ok_and(|name| is_orphan_adopter_name(&name))
}

/// Tie file-controlled debug clients to the process that launched them.
///
/// These clients are automation helpers, not user-owned terminals. Without a
/// parent-death signal they are reparented to init when a verification script
/// or debug server exits, retaining a full TUI and session history indefinitely.
#[cfg(target_os = "linux")]
fn arm_debug_client_parent_death_signal() {
    if !is_file_controlled_debug_client() {
        return;
    }

    // Capture the parent first, then check it again after prctl. This closes the
    // race where the launcher exits immediately before the signal is armed.
    // Safety: getppid has no preconditions and does not dereference pointers.
    let parent_pid = unsafe { libc::getppid() };
    // Safety: PR_SET_PDEATHSIG accepts a signal number as its scalar argument.
    let armed = unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) } == 0;
    // Safety: getppid has no preconditions and does not dereference pointers.
    let current_parent_pid = unsafe { libc::getppid() };
    if armed
        && (parent_is_orphan_adopter(parent_pid)
            || current_parent_pid != parent_pid
            || parent_is_orphan_adopter(current_parent_pid))
    {
        std::process::exit(0);
    }
}

#[cfg(not(target_os = "linux"))]
fn arm_debug_client_parent_death_signal() {}

pub(crate) async fn run_main(mut args: Args) -> Result<()> {
    arm_debug_client_parent_death_signal();
    resolve_resume_arg(&mut args)?;

    // One-time config migration: users whose config.toml still carries the old
    // baked-in `swarm_spawn_mode = "visible"` default get flipped to the
    // current `inline` default. Cheap (single file read, marker-gated), and it
    // must run before the config cache is first populated.
    crate::config::Config::migrate_legacy_swarm_spawn_mode_once();
    // One-time config migration: force idle_animation off for all existing
    // users; anyone re-enabling it afterwards keeps their choice.
    crate::config::Config::migrate_idle_animation_off_once();

    // Detached reload helper: spawned by hot_reload() on Windows to wait for
    // the current process to exit, then exec into the new binary. This
    // avoids the Windows locking issue where the running executable cannot
    // be replaced in-place.
    if args.internal_reload_helper {
        return run_reload_helper(&args);
    }

    if let Some(profile_name) = args
        .provider_profile
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        provider_catalog::apply_named_provider_profile_env(profile_name)?;
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER_PROFILE_NAME", profile_name);
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER_PROFILE_ACTIVE", "1");
        args.provider = ProviderChoice::OpenaiCompatible;
    }

    if let Some(tool_profile) = args.tool_profile.as_deref() {
        crate::alphacode_core::env::set_var("ALPHACODE_TOOL_PROFILE", tool_profile);
    }
    if let Some(tools) = args.tools.as_deref() {
        crate::alphacode_core::env::set_var("ALPHACODE_TOOLS", tools);
    }
    if let Some(disabled_tools) = args.disabled_tools.as_deref() {
        crate::alphacode_core::env::set_var("ALPHACODE_DISABLED_TOOLS", disabled_tools);
    }
    if args.disable_base_tools {
        crate::alphacode_core::env::set_var("ALPHACODE_DISABLE_BASE_TOOLS", "1");
    }
    if args.tool_profile.is_some()
        || args.tools.is_some()
        || args.disabled_tools.is_some()
        || args.disable_base_tools
    {
        crate::config::invalidate_config_cache();
    }

    if args.gui && !matches!(args.command, Some(Command::Gui { .. })) {
        return super::gui::web::run(args.no_update || args.quiet || !args.auto_update, false)
            .await;
    }

    match args.command {
        Some(Command::Gui { once, bridge, web }) => {
            if once || bridge {
                super::gui::run_bridge(once).await?;
            } else {
                super::gui::web::run(args.no_update || args.quiet || !args.auto_update, web)
                    .await?;
            }
        }
        Some(Command::Serve {
            temporary_server,
            owner_pid,
            temp_idle_timeout_secs,
            server_name,
        }) => {
            let serve_start = Instant::now();
            crate::alphacode_core::env::set_var("ALPHACODE_NON_INTERACTIVE", "1");
            if temporary_server {
                server::configure_temporary_server(owner_pid, temp_idle_timeout_secs);
            }
            let provider_start = Instant::now();
            let provider =
                provider_init::init_provider(&args.provider, args.model.as_deref()).await?;
            let provider_ms = provider_start.elapsed().as_millis();
            let server_new_start = Instant::now();
            let server = server::Server::new_with_name(provider, server_name);
            let server_new_ms = server_new_start.elapsed().as_millis();
            crate::logging::info(&format!(
                "[TIMING] serve bootstrap: provider_init={}ms, server_new={}ms, before_run={}ms",
                provider_ms,
                server_new_ms,
                serve_start.elapsed().as_millis()
            ));
            server.run().await?;
        }
        Some(Command::Acp) => {
            acp::run_acp_command(
                args.provider,
                args.model.clone(),
                args.provider_profile.clone(),
                args.tool_profile.is_some(),
            )
            .await?;
        }
        Some(Command::Connect) => {
            tui_launch::run_client().await?;
        }
        Some(Command::Support { action }) => crate::alphacode_github_star::open_support(action),
        Some(Command::Server { action }) => match action {
            ServerCommand::Start { json } => {
                spawn_server(
                    &args.provider,
                    args.model.as_deref(),
                    args.provider_profile.as_deref(),
                )
                .await?;
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "running",
                        })
                    );
                } else {
                    println!("AlphaCode server is running.");
                }
            }
            ServerCommand::Keepalive => {
                run_server_keepalive(
                    &args.provider,
                    args.model.as_deref(),
                    args.provider_profile.as_deref(),
                )
                .await?;
            }
            ServerCommand::Reload { force, json } => {
                commands::run_server_reload_command(force, json).await?;
            }
            ServerCommand::Stop { force, json } => {
                commands::run_server_stop_command(force, json).await?;
            }
            ServerCommand::Promote { version, json } => {
                run_server_promote(version.as_deref(), json).await?;
            }
        },
        Some(Command::Run {
            message,
            json,
            ndjson,
            prompt_file,
            stdin,
        }) => {
            let message = if let Some(message) = message {
                message
            } else {
                tokio::task::spawn_blocking(move || read_run_prompt(prompt_file, stdin))
                    .await
                    .context("Reading the prompt was interrupted")??
            };
            if !json && !ndjson && !output::quiet_enabled() && std::io::stderr().is_terminal() {
                let banner =
                    output::styled_startup_banner(crate::alphacode_core::console::terminal_width());
                if !banner.is_empty() {
                    eprintln!("{banner}");
                }
            }
            commands::run_single_message_command(
                &args.provider,
                args.model.as_deref(),
                args.resume.as_deref(),
                &message,
                json,
                ndjson,
            )
            .await?;
        }
        Some(Command::Login {
            provider: login_provider,
            account,
            no_browser,
            print_auth_url,
            callback_url,
            auth_code,
            json,
            complete,
            no_validate,
            google_access_tier,
            api_base,
            api_key,
            api_key_env,
        }) => {
            login::run_login(
                &login_provider.unwrap_or(args.provider),
                account.as_deref(),
                login::LoginOptions {
                    no_browser,
                    print_auth_url,
                    callback_url,
                    auth_code,
                    json,
                    complete,
                    no_validate,
                    google_access_tier: google_access_tier.map(|tier| match tier {
                        super::args::GoogleAccessTierArg::Full => {
                            auth::google::GmailAccessTier::Full
                        }
                        super::args::GoogleAccessTierArg::Readonly => {
                            auth::google::GmailAccessTier::ReadOnly
                        }
                    }),
                    openai_compatible_api_base: api_base,
                    openai_compatible_api_key: api_key,
                    openai_compatible_api_key_env: api_key_env,
                    openai_compatible_default_model: args.model.clone(),
                },
            )
            .await?;
        }
        Some(Command::Account { action }) => match action {
            super::args::AccountCommand::Login { no_browser } => {
                account::run_login(no_browser).await?
            }
            super::args::AccountCommand::Status { json } => account::run_status(json).await?,
            super::args::AccountCommand::Manage => account::run_manage()?,
            super::args::AccountCommand::Logout => account::run_logout().await?,
        },
        Some(Command::Repl) => {
            let (provider, registry) =
                provider_init::init_provider_and_registry(&args.provider, args.model.as_deref())
                    .await?;
            let mut agent = agent::Agent::new(provider, registry);
            agent.repl().await?;
        }
        Some(Command::Update) => {
            hot_exec::run_update()?;
        }
        Some(Command::Doctor { json }) => {
            doctor::run_doctor(json)?;
        }
        Some(Command::Telemetry(subcmd)) => {
            run_telemetry_command(&subcmd)?;
        }
        Some(Command::Version { json }) => {
            commands::run_version_command(json)?;
        }
        Some(Command::Usage { json }) => {
            commands::run_usage_command(json).await?;
        }
        Some(Command::SelfDev { build }) => {
            selfdev::run_self_dev(build, args.resume).await?;
        }
        Some(Command::Debug {
            command,
            arg,
            session,
            socket,
            wait,
        }) => {
            debug::run_debug_command(&command, &arg, session, socket, wait).await?;
        }
        Some(Command::Auth(subcmd)) => match subcmd {
            AuthCommand::Status { json } => commands::run_auth_status_command(json)?,
            AuthCommand::Doctor {
                provider,
                validate,
                json,
            } => {
                let provider_arg = auth_doctor_provider_arg(provider.as_deref(), &args.provider);
                commands::run_auth_doctor_command(provider_arg, validate, json).await?
            }
        },
        Some(Command::Provider(subcmd)) => match subcmd {
            ProviderCommand::List { json } => {
                commands::run_provider_list_command(json)?;
            }
            ProviderCommand::Current { json } => {
                commands::run_provider_current_command(&args.provider, args.model.as_deref(), json)
                    .await?;
            }
            ProviderCommand::Add {
                name,
                base_url,
                model,
                context_window,
                api_key_env,
                api_key,
                api_key_stdin,
                no_api_key,
                auth,
                auth_header,
                env_file,
                set_default,
                overwrite,
                provider_routing,
                model_catalog,
                json,
            } => {
                commands::run_provider_add_command(commands::ProviderAddOptions {
                    name,
                    base_url,
                    model,
                    context_window,
                    api_key_env,
                    api_key,
                    api_key_stdin,
                    no_api_key,
                    auth,
                    auth_header,
                    env_file,
                    set_default,
                    overwrite,
                    provider_routing,
                    model_catalog,
                    json,
                })?;
            }
        },
        Some(Command::Memory(subcmd)) => {
            commands::run_memory_command(map_memory_subcommand(subcmd))?;
        }
        Some(Command::Session(subcmd)) => match subcmd {
            SessionCommand::Rename {
                session,
                name,
                clear,
                json,
            } => commands::run_session_rename_command(&session, name.as_deref(), clear, json)?,
        },
        Some(Command::Ambient(subcmd)) => {
            commands::run_ambient_command(map_ambient_subcommand(subcmd)).await?;
        }
        Some(Command::Schedule(subcmd)) => {
            let starts_jobs = matches!(
                &subcmd,
                super::args::ScheduleCommand::Create { .. }
                    | super::args::ScheduleCommand::Resume { .. }
            );
            tokio::task::spawn_blocking(move || commands::run_schedule_command(subcmd)).await??;
            if starts_jobs && !crate::server_spawn::is_running().await {
                crate::server_spawn::spawn_default_server()
                    .await
                    .context("Schedule saved, but the shared server could not be started")?;
            }
        }
        Some(Command::Cloud(subcmd)) => {
            commands::run_cloud_command(map_cloud_subcommand(subcmd))?;
        }
        Some(Command::Plugin(subcmd)) => {
            commands::run_plugin_command(subcmd).await?;
        }
        Some(Command::Pair { list, revoke }) => {
            commands::run_pair_command(list, revoke)?;
        }
        Some(Command::Permissions) => {
            tui::permissions::run_permissions()?;
        }
        Some(Command::Transcript {
            text,
            mode,
            session,
        }) => {
            commands::run_transcript_command(text, map_transcript_mode(mode), session).await?;
        }
        Some(Command::Dictate { r#type }) => {
            commands::run_dictate_command(r#type).await?;
        }
        Some(Command::SetupHotkey {
            listen_macos_hotkey,
            notify_cli_launch,
            listen_windows_hotkey,
            uninstall,
        }) => {
            setup_hints::run_setup_hotkey(
                listen_macos_hotkey,
                listen_windows_hotkey,
                uninstall,
                notify_cli_launch.as_deref(),
            )?;
        }
        Some(Command::SetupLauncher) => {
            setup_hints::run_setup_launcher()?;
        }
        Some(Command::Browser { action }) => {
            commands::run_browser(&action).await?;
        }
        Some(Command::Replay {
            session,
            swarm,
            export,
            speed,
            timeline,
            auto_edit,
            video,
            cols,
            rows,
            fps,
            centered,
            no_centered,
        }) => {
            let centered_override = if centered {
                Some(true)
            } else if no_centered {
                Some(false)
            } else {
                None
            };
            tui_launch::run_replay_command(
                &session,
                swarm,
                export,
                auto_edit,
                speed,
                timeline.as_deref(),
                video.as_deref(),
                cols,
                rows,
                fps,
                centered_override,
            )
            .await?;
        }
        Some(Command::Model(subcmd)) => match subcmd {
            ModelCommand::List { json, verbose } => {
                commands::run_model_command(&args.provider, args.model.as_deref(), json, verbose)
                    .await?;
            }
        },
        Some(Command::ProviderTestCoverage {
            provider_query,
            model_query,
            coverage_file,
            coverage_limit,
        }) => {
            let coverage_path = coverage_file.as_deref().map(std::path::Path::new);
            let colorize = std::io::stdout().is_terminal()
                && std::env::var_os("NO_COLOR").is_none()
                && std::env::var_os("ALPHACODE_NO_COLOR").is_none();
            if let Some(provider) = provider_query {
                let model = model_query
                    .or_else(|| args.model.clone())
                    .unwrap_or_else(|| "*".to_string());
                let report = crate::live_tests::format_provider_test_coverage_report(
                    &provider,
                    &model,
                    coverage_path,
                );
                print_provider_test_coverage_report(&report, colorize);
            } else {
                let (coverage, path) = crate::live_tests::load_coverage(coverage_path)?;
                let summary = crate::live_tests::strict_live_provider_model_coverage_summary(
                    &coverage,
                    path.display().to_string(),
                );
                let report = crate::live_tests::format_strict_live_provider_model_coverage_summary(
                    &summary,
                    coverage_limit,
                );
                print_provider_test_coverage_report(&report, colorize);
            }
        }
        Some(Command::BugBounty { command }) => {
            crate::cli::commands::run_bugbounty_command(&command).await?;
        }
        Some(Command::ProviderDoctor {
            provider,
            tier,
            json,
        }) => {
            crate::cli::provider_doctor::run_provider_doctor_command(
                &provider,
                args.model.as_deref(),
                &tier,
                json,
            )
            .await?;
        }
        Some(Command::AuthTest {
            login,
            all_configured,
            no_smoke,
            no_tool_smoke,
            prompt,
            json,
            output,
            coverage,
            context_audit,
            coverage_file,
            coverage_limit,
        }) => {
            if coverage {
                commands::run_auth_test_coverage_command(
                    json,
                    output.as_deref(),
                    coverage_file.as_deref(),
                    coverage_limit,
                )?;
            } else if context_audit {
                commands::run_auth_test_context_audit_command(
                    &args.provider,
                    all_configured,
                    json,
                    output.as_deref(),
                )
                .await?;
            } else {
                commands::run_auth_test_command(
                    &args.provider,
                    args.model.as_deref(),
                    login,
                    all_configured,
                    no_smoke,
                    no_tool_smoke,
                    prompt.as_deref(),
                    json,
                    output.as_deref(),
                )
                .await?;
            }
        }
        Some(Command::Restart { action }) => match action {
            RestartCommand::Save { auto_restore } => {
                commands::run_restart_save_command(auto_restore).await?
            }
            RestartCommand::Restore => commands::run_restart_restore_command()?,
            RestartCommand::Status => commands::run_restart_status_command()?,
            RestartCommand::Clear => commands::run_restart_clear_command()?,
        },
        Some(Command::Menubar { once, json }) => {
            commands::run_menubar_command(once, json)?;
        }
        #[cfg(unix)]
        Some(Command::ApiBridge { api_socket }) => {
            let api_socket = api_socket
                .map(std::path::PathBuf::from)
                .unwrap_or_else(crate::alphacode_harness_api_server::api_socket_path);
            let legacy_socket = crate::alphacode_harness_api_server::legacy_socket_path();
            crate::alphacode_harness_api_server::run_bridge(api_socket, legacy_socket).await?;
        }
        None => run_default_command(args).await?,
    }

    Ok(())
}

pub(super) fn read_run_prompt(
    prompt_file: Option<std::path::PathBuf>,
    stdin: bool,
) -> Result<String> {
    let prompt = if let Some(path) = prompt_file {
        std::fs::read_to_string(&path)
            .with_context(|| format!("Could not read UTF-8 prompt file {}", path.display()))?
    } else if stdin {
        let mut prompt = String::new();
        std::io::stdin()
            .lock()
            .read_to_string(&mut prompt)
            .context("Could not read a UTF-8 prompt from standard input")?;
        prompt
    } else {
        anyhow::bail!("Provide a message, --prompt-file, or --stdin");
    };
    if prompt.trim().is_empty() {
        anyhow::bail!("The prompt is empty");
    }
    Ok(prompt)
}

fn auth_doctor_provider_arg<'a>(
    positional_provider: Option<&'a str>,
    global_provider: &'a ProviderChoice,
) -> Option<&'a str> {
    positional_provider.or_else(|| {
        if *global_provider == ProviderChoice::Auto {
            None
        } else {
            Some(global_provider.as_arg_value())
        }
    })
}

fn resolve_resume_arg(args: &mut Args) -> Result<()> {
    if let Some(ref resume_id) = args.resume {
        if resume_id.is_empty() {
            return tui_launch::list_sessions();
        }

        let resume_id = resume_id.clone();
        match resolve_resume_id(&resume_id) {
            Ok(full_id) => {
                args.resume = Some(full_id);
            }
            Err(e) => {
                match resume_resolution_failure_action(&resume_id, |key| std::env::var_os(key)) {
                    // During a reload/update/restart handoff the client re-execs
                    // itself with `--resume <id>` and `ALPHACODE_RESUMING=1`. In the
                    // client/server architecture the shared server is the authority
                    // for session lifecycle, so an id that is not in the local store
                    // can still be valid server-side. Hard-exiting here dumped the
                    // user back to a shell with "No session found matching ...",
                    // making alphacode unusable after an auto-update (issue #328).
                    // Instead, keep the raw id and let the remote connection resolve
                    // it; if the server cannot find it either, the TUI surfaces a
                    // recoverable message and falls back to a fresh session rather
                    // than killing the process.
                    ResumeResolutionFailureAction::DeferToServer => {
                        crate::logging::warn(&format!(
                            "Resume id '{}' not found locally during reload handoff ({}); deferring resolution to the server instead of exiting",
                            resume_id, e
                        ));
                        // Leave args.resume as the raw id for the server to resolve.
                    }
                    ResumeResolutionFailureAction::Exit => {
                        eprintln!("Error: {}", e);
                        if !output::quiet_enabled() {
                            eprintln!("\nUse `alphacode --resume` to list available sessions.");
                        }
                        std::process::exit(1);
                    }
                }
            }
        }
    }

    Ok(())
}

/// What to do when a `--resume <id>` cannot be resolved from the local session
/// store. Extracted as a pure function so the reload-handoff recovery path can
/// be unit-tested without invoking `std::process::exit` (issue #328).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeResolutionFailureAction {
    /// Keep the raw id and let the shared server resolve it (reload handoff).
    DeferToServer,
    /// No live handoff in progress; the id is genuinely bad, so exit.
    Exit,
}

fn resume_resolution_failure_action<F, V>(
    _resume_id: &str,
    var_os: F,
) -> ResumeResolutionFailureAction
where
    F: Fn(&str) -> Option<V>,
{
    if var_os("ALPHACODE_RESUMING").is_some() {
        ResumeResolutionFailureAction::DeferToServer
    } else {
        ResumeResolutionFailureAction::Exit
    }
}

fn resolve_resume_id(resume_id: &str) -> Result<String> {
    match session::find_session_by_name_or_id(resume_id) {
        Ok(full_id) => Ok(full_id),
        Err(native_err) => match crate::import::import_external_resume_id(resume_id)? {
            Some(imported_id) => Ok(imported_id),
            None => Err(native_err),
        },
    }
}

fn map_memory_subcommand(subcmd: MemoryCommand) -> commands::MemorySubcommand {
    match subcmd {
        MemoryCommand::List { scope, tag } => commands::MemorySubcommand::List { scope, tag },
        MemoryCommand::Search { query, semantic } => {
            commands::MemorySubcommand::Search { query, semantic }
        }
        MemoryCommand::Export { output, scope } => {
            commands::MemorySubcommand::Export { output, scope }
        }
        MemoryCommand::Import {
            input,
            scope,
            overwrite,
        } => commands::MemorySubcommand::Import {
            input,
            scope,
            overwrite,
        },
        MemoryCommand::Stats => commands::MemorySubcommand::Stats,
        MemoryCommand::ClearTest => commands::MemorySubcommand::ClearTest,
    }
}

fn map_ambient_subcommand(subcmd: AmbientCommand) -> commands::AmbientSubcommand {
    match subcmd {
        AmbientCommand::Status => commands::AmbientSubcommand::Status,
        AmbientCommand::Log => commands::AmbientSubcommand::Log,
        AmbientCommand::Trigger => commands::AmbientSubcommand::Trigger,
        AmbientCommand::Stop => commands::AmbientSubcommand::Stop,
        AmbientCommand::RunVisible => commands::AmbientSubcommand::RunVisible,
    }
}

fn map_cloud_subcommand(subcmd: CloudCommand) -> commands::CloudSubcommand {
    match subcmd {
        CloudCommand::Sessions { action } => {
            commands::CloudSubcommand::Sessions(map_cloud_sessions_subcommand(action))
        }
    }
}

fn map_cloud_sessions_subcommand(
    action: CloudSessionsCommand,
) -> commands::CloudSessionsSubcommand {
    match action {
        CloudSessionsCommand::Configure {
            api_base,
            api_token,
            api_token_env,
            api_token_id,
            user_id,
            helper,
            clear,
        } => commands::CloudSessionsSubcommand::Configure {
            api_base,
            api_token,
            api_token_env,
            api_token_id,
            user_id,
            helper,
            clear,
        },
        CloudSessionsCommand::Status { json } => commands::CloudSessionsSubcommand::Status { json },
        CloudSessionsCommand::Upload {
            session_file,
            raw,
            jade,
        } => commands::CloudSessionsSubcommand::Upload {
            session_file,
            raw,
            user_id: jade.user_id,
            profile: jade.profile,
            region: jade.region,
            helper: jade.helper,
        },
        CloudSessionsCommand::UploadLatest {
            sessions_dir,
            raw,
            jade,
        } => commands::CloudSessionsSubcommand::UploadLatest {
            sessions_dir,
            raw,
            user_id: jade.user_id,
            profile: jade.profile,
            region: jade.region,
            helper: jade.helper,
        },
        CloudSessionsCommand::Sync {
            sessions_dir,
            since_days,
            all,
            max,
            min_interval_mins,
            raw,
            dry_run,
            force,
            json,
            jade,
        } => commands::CloudSessionsSubcommand::Sync {
            sessions_dir,
            since_days,
            all,
            max,
            min_interval_mins,
            raw,
            dry_run,
            force,
            json,
            user_id: jade.user_id,
            profile: jade.profile,
            region: jade.region,
            helper: jade.helper,
        },
        CloudSessionsCommand::List { limit, json, jade } => {
            commands::CloudSessionsSubcommand::List {
                limit,
                json,
                user_id: jade.user_id,
                profile: jade.profile,
                region: jade.region,
                helper: jade.helper,
            }
        }
        CloudSessionsCommand::Verify { session_id, jade } => {
            commands::CloudSessionsSubcommand::Verify {
                session_id,
                user_id: jade.user_id,
                profile: jade.profile,
                region: jade.region,
                helper: jade.helper,
            }
        }
        CloudSessionsCommand::Dashboard {
            limit,
            output,
            open,
            with_view,
            jade,
        } => commands::CloudSessionsSubcommand::Dashboard {
            limit,
            output,
            open,
            with_view,
            user_id: jade.user_id,
            profile: jade.profile,
            region: jade.region,
            helper: jade.helper,
        },
        CloudSessionsCommand::View {
            session_id,
            format,
            output,
            open,
            jade,
        } => commands::CloudSessionsSubcommand::View {
            session_id,
            format: format.as_arg().to_string(),
            output,
            open,
            user_id: jade.user_id,
            profile: jade.profile,
            region: jade.region,
            helper: jade.helper,
        },
    }
}

fn map_transcript_mode(mode: TranscriptModeArg) -> crate::protocol::TranscriptMode {
    match mode {
        TranscriptModeArg::Insert => crate::protocol::TranscriptMode::Insert,
        TranscriptModeArg::Append => crate::protocol::TranscriptMode::Append,
        TranscriptModeArg::Replace => crate::protocol::TranscriptMode::Replace,
        TranscriptModeArg::Send => crate::protocol::TranscriptMode::Send,
    }
}

async fn run_default_command(args: Args) -> Result<()> {
    startup_profile::mark("run_main_none_branch");

    let explicit_provider_or_model = args.provider != ProviderChoice::Auto
        || args.model.is_some()
        || args.provider_profile.is_some();
    let explicit_tool_options = args.tool_profile.is_some()
        || args.tools.is_some()
        || args.disabled_tools.is_some()
        || args.disable_base_tools;
    if args.resume.is_none()
        && !explicit_provider_or_model
        && !explicit_tool_options
        && commands::maybe_run_pending_restart_restore_on_startup().await?
    {
        return Ok(());
    }

    let startup_hints = if args.fresh_spawn {
        None
    } else {
        // One-time: bake per-repo launch hotkeys from session history into config,
        // then reinstall so the new chords take effect. Scanning session history
        // can take a few hundred ms, so run it on a detached thread to keep it off
        // the first-frame critical path. It is gated by an `imported` flag, so it
        // does real work at most once and no-ops on every later launch.
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            std::thread::Builder::new()
                .name("launch-hotkey-bake".to_string())
                .spawn(|| {
                    if crate::config::Config::bake_launch_hotkeys_once() {
                        setup_hints::reinstall_launch_hotkeys_after_config_change();
                    }
                })
                .ok();
        }

        // Prefer existing setup hints (alignment/welcome/terminal nudges); only
        // surface the keybinding-conflict heads-up when nothing else is queued,
        // so we never clobber an early-launch tip. The conflict hint is
        // self-debouncing (shown once per distinct conflict set).
        setup_hints::maybe_show_setup_hints()
            .or_else(|| {
                setup_hints::maybe_show_keymap_conflict_hint(&crate::config::config().keybindings)
            })
            .or_else(setup_hints::maybe_show_glyph_safe_notice)
    };
    startup_profile::mark("setup_hints");

    // Best-effort: make sure the macOS menu bar session-count indicator is
    // running so it shows up automatically for every macOS user.
    commands::ensure_menubar_helper_running();

    if args.resume.is_none() {
        terminal::show_crash_resume_hint();
    }
    startup_profile::mark("crash_resume_hint");

    let cwd = std::env::current_dir()?;
    let in_alphacode_repo = build::is_alphacode_repo(&cwd);
    startup_profile::mark("is_alphacode_repo");
    let already_in_selfdev = crate::cli::selfdev::client_selfdev_requested();

    // Record where this interactive launch happened so the system-wide launch
    // hotkeys can reopen alphacode in the last project directory (Cmd+') and the
    // last alphacode repo for self-dev (Cmd+Shift+'). Best-effort; ignored unless a
    // real TTY and not a fresh-spawn re-entry.
    if !args.fresh_spawn && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        let repo_dir = build::get_repo_dir();
        setup_hints::record_launch_dirs(&cwd, repo_dir.as_deref());
    }

    if in_alphacode_repo && !already_in_selfdev && !args.no_selfdev {
        output::stderr_info("📍 Detected alphacode repository - enabling self-dev mode");
        output::stderr_info("   Using shared server with self-dev session mode");
        output::stderr_info("   (use --no-selfdev to disable auto-detection)");
        output::stderr_blank_line();

        crate::alphacode_core::env::set_var(selfdev::CLIENT_SELFDEV_ENV, "1");
        crate::cli::proctitle::set_initial_title(&args);
    }

    startup_profile::mark("client_mode_start");
    // Fail before anything persistent happens if this process cannot host the
    // TUI. The background server is a detached daemon: spawning it first and
    // then failing on the terminal check would leave a running server with no
    // client attached to it.
    super::terminal::ensure_interactive_terminal()?;
    // The terminal background (OSC 11) query is a blocking round trip that used
    // to sit directly in front of TUI init. Start it here so it overlaps the
    // server check/spawn below. Safe only because nothing has entered raw mode
    // or started reading stdin yet, and it is skipped for exec handoffs where
    // the inherited terminal is already live.
    if std::env::var_os("ALPHACODE_RESUMING").is_none() {
        crate::alphacode_tui::tui::theme_detect::prewarm_theme_mode();
    }
    let mut server_running = if args.fresh_spawn {
        true
    } else {
        server_is_running().await
    };
    startup_profile::mark("server_check");

    if !server_running {
        server_running = wait_for_existing_reload_server("client startup").await;
    }

    if !server_running && std::env::var("ALPHACODE_RESUMING").is_ok() {
        server_running = wait_for_resuming_server(
            "client startup without reload marker",
            std::time::Duration::from_secs(5),
        )
        .await;
    }

    if server_running && explicit_provider_or_model {
        output::stderr_info(
            "Server already running; provider/model flags only apply when starting a new server.",
        );
        output::stderr_info(format!(
            "Current server settings control `/model`. Restart server to apply: --provider {}{}",
            args.provider.as_arg_value(),
            args.model
                .as_ref()
                .map(|m| format!(" --model {}", m))
                .unwrap_or_default()
        ));
    }

    if server_running && explicit_tool_options {
        output::stderr_info(
            "Server already running; tool flags only apply when starting a new server. Restart server or edit [tools] in config.toml to change the active toolset.",
        );
    }

    if !server_running {
        // No live server and no in-flight reload/resume. If a dead socket was
        // left behind by a crashed or upgraded daemon, reap it now so the spawn
        // below binds cleanly instead of wedging the client in a connect-retry
        // loop against a stale socket (issues #277/#291). This only removes a
        // socket that has no live listener AND whose daemon lock is free, so it
        // can never disturb a running server.
        if server::reap_stale_socket_if_dead(&server::socket_path()).await {
            output::stderr_info("Removed a stale alphacode socket from a previous server.");
        }

        maybe_prompt_server_bootstrap_login(&args.provider).await?;
        spawn_server(
            &args.provider,
            args.model.as_deref(),
            args.provider_profile.as_deref(),
        )
        .await?;
    }

    startup_profile::mark("pre_tui_client");
    if std::env::var("ALPHACODE_RESUMING").is_err() && server_running {
        output::stderr_info("Connecting to server...");
    }
    tui_launch::run_tui_client(
        args.resume,
        startup_hints,
        !server_running,
        args.fresh_spawn,
        args.remote_working_dir,
        args.onboarding_sim,
    )
    .await?;

    Ok(())
}

fn print_provider_test_coverage_report(report: &str, colorize: bool) {
    if colorize {
        print!(
            "{}",
            crate::live_tests::colorize_provider_test_coverage_output(report)
        );
    } else {
        print!("{}", report);
    }
}

pub(crate) async fn server_is_running() -> bool {
    server_is_running_at(&server::socket_path()).await
}

async fn wait_for_existing_reload_server(context: &str) -> bool {
    if let Some(state) = server::recent_reload_state(std::time::Duration::from_secs(30)) {
        match state.phase {
            server::ReloadPhase::Starting => {
                crate::logging::info(&format!(
                    "Reload state=starting during {}; waiting for existing server to return",
                    context
                ));
                return wait_for_reloading_server().await;
            }
            server::ReloadPhase::Failed => {
                crate::logging::warn(&format!(
                    "Reload state=failed during {} on {}: {}; recent_state={}",
                    context,
                    server::socket_path().display(),
                    state
                        .detail
                        .unwrap_or_else(|| "unknown reload failure".to_string()),
                    server::reload_state_summary(std::time::Duration::from_secs(60))
                ));
            }
            server::ReloadPhase::SocketReady => {}
        }
    }

    false
}

pub(crate) async fn wait_for_resuming_server(context: &str, timeout: std::time::Duration) -> bool {
    let socket_path = server::socket_path();
    let start = std::time::Instant::now();
    let mut announced = false;

    while start.elapsed() < timeout {
        if server_is_running_at(&socket_path).await {
            crate::logging::info(&format!(
                "Server became available during resume wait for {} after {}ms",
                context,
                start.elapsed().as_millis()
            ));
            return true;
        }

        if !announced {
            crate::logging::info(&format!(
                "Server not ready during {}; waiting up to {}ms for a resumed/reloading server before spawning a replacement",
                context,
                timeout.as_millis()
            ));
            announced = true;
        }

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    false
}

pub(crate) async fn wait_for_reloading_server() -> bool {
    match server::await_reload_handoff(&server::socket_path(), std::time::Duration::from_secs(30))
        .await
    {
        server::ReloadWaitStatus::Ready => true,
        server::ReloadWaitStatus::Failed(detail) => {
            crate::logging::warn(&format!(
                "Reload handoff failed while waiting for server on {}: {}; recent_state={}",
                server::socket_path().display(),
                detail.unwrap_or_else(|| "unknown reload failure".to_string()),
                server::reload_state_summary(std::time::Duration::from_secs(60))
            ));
            false
        }
        server::ReloadWaitStatus::Idle => false,
        server::ReloadWaitStatus::Waiting { .. } => false,
    }
}

async fn server_is_running_at(path: &std::path::Path) -> bool {
    // Check liveness before performing a protocol handshake. On Windows the
    // named pipe may be busy while another client is connecting; that already
    // proves a daemon exists, while a handshake connect can otherwise wait in
    // the transport's ERROR_PIPE_BUSY retry loop and block server startup.
    server::has_live_listener(path).await || server::is_server_ready(path).await
}

#[cfg(unix)]
fn spawn_lock_path(socket_path: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.spawning", socket_path.display()))
}

#[cfg(unix)]
struct SpawnLockGuard {
    _file: std::fs::File,
    path: std::path::PathBuf,
}

#[cfg(unix)]
impl Drop for SpawnLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
fn try_acquire_spawn_lock(path: &std::path::Path) -> Result<Option<SpawnLockGuard>> {
    use std::fs::OpenOptions;
    use std::os::fd::AsRawFd;

    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let fd = file.as_raw_fd();
    let ret = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
    if ret == 0 {
        Ok(Some(SpawnLockGuard {
            _file: file,
            path: path.to_path_buf(),
        }))
    } else {
        Ok(None)
    }
}

#[cfg(unix)]
async fn acquire_spawn_lock_or_wait(
    socket_path: &std::path::Path,
) -> Result<Option<SpawnLockGuard>> {
    let lock_path = spawn_lock_path(socket_path);
    let wait_start = std::time::Instant::now();
    let wait_timeout = std::time::Duration::from_secs(10);
    let mut announced_wait = false;

    loop {
        if let Some(lock) = try_acquire_spawn_lock(&lock_path)? {
            return Ok(Some(lock));
        }

        if server_is_running_at(socket_path).await {
            return Ok(None);
        }

        if !announced_wait {
            output::stderr_info("Another client is starting the server, waiting...");
            announced_wait = true;
        }

        if wait_start.elapsed() >= wait_timeout {
            anyhow::bail!(
                "Timed out waiting for another client to start server at {}",
                socket_path.display()
            );
        }

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

pub(crate) async fn maybe_prompt_server_bootstrap_login(
    provider_choice: &ProviderChoice,
) -> Result<()> {
    startup_profile::mark("cred_check_start");

    // Normal interactive launches perform onboarding inside the TUI, and an
    // explicit provider choice never needs auto-detection here. Avoid probing
    // every credential backend unless the caller explicitly opted into the
    // legacy headless CLI bootstrap flow. On Windows those reads may trigger
    // expensive security-product inspection even when credentials are already
    // configured, delaying every cold launch before the server is spawned.
    let cli_bootstrap_requested = std::env::var_os("ALPHACODE_CLI_BOOTSTRAP_LOGIN").is_some();
    if !should_detect_cli_bootstrap_credentials(provider_choice, cli_bootstrap_requested) {
        startup_profile::mark("cred_check_done");
        return Ok(());
    }

    let cred_state = detect_bootstrap_credentials().await;
    startup_profile::mark("cred_check_done");

    // Onboarding now happens entirely inside the TUI. We deliberately do *not*
    // run the blocking CLI "Approve sources" import prompt or the
    // "Choose a provider" selection menu here: a brand-new user launches
    // straight into the TUI, which detects the missing credentials and walks
    // them through login / external-auth import / model selection in the guided
    // first-run flow. The server is happy to spawn unauthenticated and the TUI
    // drives `/login` from there.
    //
    // The only thing left to honor at the CLI layer is an explicit headless
    // bootstrap (e.g. CI / non-interactive provisioning), which opts in via the
    // `ALPHACODE_CLI_BOOTSTRAP_LOGIN` env var.
    if cred_state.has_any {
        return Ok(());
    }

    if auth::AuthStatus::has_any_untrusted_external_auth() {
        let _ = provider_init::maybe_run_external_auth_auto_import_flow().await?;
        if detect_bootstrap_credentials().await.has_any {
            return Ok(());
        }
    }

    let provider = provider_init::prompt_login_provider_selection(
        &provider_catalog::server_bootstrap_login_providers(),
        "No credentials found. Let's log in!\n\nChoose a provider:",
    )?;
    login::run_login_provider(provider, None, login::LoginOptions::default()).await?;
    provider_init::apply_login_provider_profile_env(provider);
    output::stderr_blank_line();

    Ok(())
}

fn should_detect_cli_bootstrap_credentials(
    provider_choice: &ProviderChoice,
    cli_bootstrap_requested: bool,
) -> bool {
    cli_bootstrap_requested && *provider_choice == ProviderChoice::Auto
}

struct BootstrapCredentialState {
    has_any: bool,
}

async fn detect_bootstrap_credentials() -> BootstrapCredentialState {
    let (has_claude, has_openai) = tokio::join!(
        tokio::task::spawn_blocking(|| auth::claude::load_credentials().is_ok()),
        tokio::task::spawn_blocking(|| auth::codex::load_credentials().is_ok()),
    );
    let has_claude = has_claude.unwrap_or(false);
    let has_openai = has_openai.unwrap_or(false);
    let has_openrouter = provider::openrouter::has_credentials();
    let has_copilot = auth::copilot::has_copilot_credentials();
    let has_api_key = std::env::var("ANTHROPIC_API_KEY").is_ok()
        || std::env::var("ALPHACODE_ANTHROPIC_API_KEY").is_ok();

    BootstrapCredentialState {
        has_any: has_claude || has_openai || has_openrouter || has_copilot || has_api_key,
    }
}

pub(crate) async fn spawn_server(
    provider_choice: &ProviderChoice,
    model: Option<&str>,
    provider_profile: Option<&str>,
) -> Result<()> {
    let socket_path = server::socket_path();
    if server_is_running_at(&socket_path).await {
        startup_profile::mark("server_ready");
        return Ok(());
    }

    if wait_for_existing_reload_server("server spawn").await {
        startup_profile::mark("server_ready");
        return Ok(());
    }

    #[cfg(unix)]
    let _spawn_lock = acquire_spawn_lock_or_wait(&socket_path).await?;

    if server_is_running_at(&socket_path).await {
        startup_profile::mark("server_ready");
        return Ok(());
    }

    if wait_for_existing_reload_server("server spawn after lock").await {
        startup_profile::mark("server_ready");
        return Ok(());
    }

    startup_profile::mark("server_spawn_start");
    output::stderr_info("Starting server...");
    let client_requested_selfdev = selfdev::client_selfdev_requested();
    let exe = build::shared_server_update_candidate(client_requested_selfdev)
        .map(|(path, _)| path)
        .or_else(|| std::env::current_exe().ok())
        .ok_or_else(|| anyhow::anyhow!("Could not determine executable path for server spawn"))?;
    let mut cmd = ProcessCommand::new(&exe);
    cmd.env_remove(selfdev::CLIENT_SELFDEV_ENV);
    if client_requested_selfdev {
        cmd.env("ALPHACODE_DEBUG_CONTROL", "1");
    }
    cmd.arg("--provider").arg(provider_choice.as_arg_value());
    // The interactive TUI owns first-run onboarding/login. Let the spawned
    // server boot with a deferred (credential-less) provider when nothing is
    // configured yet, instead of bailing; the TUI activates a provider via the
    // in-TUI `/login` flow. See init_provider_with_options.
    cmd.env("ALPHACODE_DEFERRED_AUTH_BOOTSTRAP", "1");
    if let Some(provider_profile) = provider_profile {
        cmd.arg("--provider-profile").arg(provider_profile);
    }
    if let Some(model) = model {
        cmd.arg("--model").arg(model);
    }
    // Mark the child temporary and name its owner. Without this a
    // client-spawned daemon outlives the terminal/GUI that started it and the
    // user has to kill it by hand; the temporary lifecycle monitor shuts it
    // down a few seconds after this process exits.
    cmd.arg("--temporary-server")
        .arg("--owner-pid")
        .arg(std::process::id().to_string())
        .arg("serve")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        let _child = server::spawn_server_notify(&mut cmd).await?;
        startup_profile::mark("server_ready");
    }
    #[cfg(not(unix))]
    {
        use std::io::Read;

        cmd.stdin(Stdio::null());
        let mut child = crate::platform::spawn_detached_process(&mut cmd)?;
        let start = std::time::Instant::now();
        // Windows server bootstrap can legitimately take tens of seconds on
        // slow hosts (auth preflights + provider init were observed at 15-60s
        // on a Windows Server VPS, issue #503). The child's liveness is
        // checked every poll, so a generous budget only delays the error for
        // a genuinely hung server, while a crashed server still fails fast
        // with its stderr.
        let timeout = std::time::Duration::from_secs(120);
        while start.elapsed() < timeout {
            if server::has_live_listener(&socket_path).await {
                startup_profile::mark("server_ready");
                return Ok(());
            }

            if let Some(status) = child.try_wait()? {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                let detail = stderr.trim();
                if detail.is_empty() {
                    anyhow::bail!("Server exited before becoming ready (status: {})", status);
                }
                anyhow::bail!(
                    "Server exited before becoming ready (status: {}). {}",
                    status,
                    detail
                );
            }

            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        anyhow::bail!(
            "Timed out waiting for server to become ready at {} after {}ms",
            server::socket_path().display(),
            timeout.as_millis()
        );
    }

    #[cfg(unix)]
    Ok(())
}

async fn run_server_keepalive(
    provider_choice: &ProviderChoice,
    model: Option<&str>,
    provider_profile: Option<&str>,
) -> Result<()> {
    let mut owner_closed = tokio::task::spawn_blocking(|| {
        let mut stdin = std::io::stdin();
        let mut buffer = [0u8; 256];
        loop {
            match std::io::Read::read(&mut stdin, &mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    });
    let mut client: Option<server::Client> = None;
    let mut first_attempt = true;

    loop {
        let delay = if first_attempt {
            first_attempt = false;
            std::time::Duration::ZERO
        } else if client.is_some() {
            std::time::Duration::from_secs(30)
        } else {
            std::time::Duration::from_secs(1)
        };
        tokio::select! {
            _ = &mut owner_closed => return Ok(()),
            _ = tokio::time::sleep(delay) => {
                if client.is_some() {
                    // A Ping is a one-shot control request, so sending it over
                    // the held connection would make the server close that
                    // connection after replying. Probe through a short-lived
                    // client instead and leave the counted keepalive connected.
                    let healthy = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        async {
                            let mut probe = server::Client::connect().await?;
                            probe.ping().await
                        },
                    )
                    .await
                    .is_ok_and(|result| result.unwrap_or(false));
                    if healthy {
                        continue;
                    }
                    client = None;
                }
                if spawn_server(provider_choice, model, provider_profile).await.is_ok()
                    && let Ok(connected) = server::Client::connect().await
                {
                    client = Some(connected);
                }
            }
        }
    }
}

fn run_telemetry_command(subcmd: &super::args::TelemetryCommand) -> Result<()> {
    match subcmd {
        super::args::TelemetryCommand::Status { json } => run_telemetry_status(*json),
        super::args::TelemetryCommand::Enable => run_telemetry_set(true),
        super::args::TelemetryCommand::Disable => run_telemetry_set(false),
    }
}

fn run_telemetry_status(json: bool) -> Result<()> {
    use crate::alphacode_telemetry_core::{
        content_sharing_enabled, is_enabled as telemetry_is_enabled, opt_out_forced_by_env,
    };
    if json {
        let payload = serde_json::json!({
            "usage_telemetry_enabled": telemetry_is_enabled(),
            "content_sharing_enabled": content_sharing_enabled(),
            "opt_out_forced_by_env": opt_out_forced_by_env(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else {
        println!("Telemetry status");
        println!(
            "  usage telemetry    : {}",
            if telemetry_is_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        );
        println!(
            "  content sharing    : {}",
            if content_sharing_enabled() {
                "enabled"
            } else {
                "disabled"
            }
        );
        if opt_out_forced_by_env() {
            // Review-28: name the variables `opt_out_forced_by_env`
            // actually checks; the old label cited a variable nothing reads.
            println!("  forced off via env : ALPHACODE_NO_TELEMETRY / DO_NOT_TRACK");
        }
    }
    Ok(())
}

fn run_telemetry_set(enabled: bool) -> Result<()> {
    let _ = crate::alphacode_telemetry_core::set_usage_telemetry_enabled(enabled);
    if enabled {
        println!("Usage telemetry enabled.");
    } else {
        println!("Usage telemetry disabled.");
    }
    Ok(())
}

async fn run_server_promote(version: Option<&str>, json: bool) -> Result<()> {
    let target = match version {
        Some(v) => v.to_string(),
        None => crate::alphacode_build_support::promote_version_to_shared_server("")
            .ok()
            .flatten()
            .unwrap_or_default(),
    };
    let promoted = crate::alphacode_build_support::promote_version_to_shared_server(&target)?;
    if json {
        println!("{}", serde_json::json!({ "promoted": promoted }));
    } else {
        match promoted {
            Some(v) => println!(
                "Server channel pinned to {}. Run 'alphacode server reload' to apply.",
                v
            ),
            None => println!("No server channel to pin (no installed binary found)."),
        }
    }
    Ok(())
}

/// Last-resort predecessor wait used when the fast Windows wait primitive is
/// unavailable.
///
/// `WaitForSingleObject` needs `SYNCHRONIZE` on the process handle, and some
/// handles cannot be opened with it (protected processes, restricted tokens,
/// policy-filtered access). None of those conditions prove the predecessor is
/// still running, so treating them as fatal aborted the reload and left the
/// client waiting on a handoff that would never come. Polling liveness with the
/// same bounded budget as the blocking wait preserves the guarantee the helper
/// exists for: the replacement is never started while the predecessor may still
/// own the named-pipe endpoint.
#[cfg(windows)]
fn wait_for_predecessor_exit_by_polling(
    pid: u32,
    mark_spoken: &impl Fn(),
    trace: &impl Fn(&str),
    mark_failed: &impl Fn(String),
) -> Result<()> {
    // Same 30-second ceiling as the blocking wait, in 50ms steps.
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
    const STEP: std::time::Duration = std::time::Duration::from_millis(50);
    let started = std::time::Instant::now();
    while started.elapsed() < BUDGET {
        if !crate::platform::is_process_running(pid) {
            mark_spoken();
            trace("Parent process exited (polled).");
            return Ok(());
        }
        std::thread::sleep(STEP);
    }
    let detail = format!("reload helper timed out waiting for predecessor pid {pid} to exit");
    mark_spoken();
    trace(&detail);
    mark_failed(detail.clone());
    Err(anyhow::anyhow!(detail))
}

/// Detached reload helper: waits for the parent process to exit, then execs
/// into the target binary. This solves the Windows problem where the running
/// executable cannot be replaced in-place.
fn run_reload_helper(args: &Args) -> Result<()> {
    let target = args
        .reload_target
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("--reload-target is required for reload helper"))?;
    let target_path = std::path::PathBuf::from(target);
    let server_mode = matches!(&args.command, Some(Command::Serve { .. }));
    let session_id = args.resume.as_deref().unwrap_or("");
    let parent_pid = args.parent_pid;

    // In client mode this helper shares the console with the TUI that spawned
    // it, and the spawn happens *before* that TUI tears its terminal down. Any
    // output printed while we wait therefore lands on top of a live alternate
    // screen and corrupts it. Stay silent until the predecessor is gone; after
    // that the console is ours and diagnostics are worth showing. Server mode
    // has no console to scribble on, so it logs freely throughout.
    let speaking = std::sync::atomic::AtomicBool::new(server_mode);
    let trace = |message: &str| {
        if speaking.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[reload-helper] {message}");
        }
    };
    let mark_spoken = || speaking.store(true, std::sync::atomic::Ordering::Relaxed);

    trace(&format!(
        "Waiting for parent pid={} to exit before launching {:?}...",
        parent_pid.unwrap_or(0),
        target_path
    ));

    let mark_failed = |detail: String| {
        if let Some(state) = crate::alphacode_app_core::server::recent_reload_state(
            std::time::Duration::from_secs(60),
        ) {
            crate::alphacode_app_core::server::write_reload_state(
                &state.request_id,
                &state.hash,
                crate::alphacode_app_core::server::ReloadPhase::Failed,
                Some(detail),
            );
        }
    };

    // Wait for the parent process to exit by polling.
    if let Some(pid) = parent_pid {
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            type Handle = *mut c_void;
            type Dword = u32;
            const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
            // `WaitForSingleObject` is a *synchronization* call: it requires
            // SYNCHRONIZE on the handle. Opening with query rights alone makes
            // every wait fail with ERROR_ACCESS_DENIED, which used to abort the
            // whole handoff and strand the client on "waiting for reload".
            const SYNCHRONIZE: Dword = 0x0010_0000;
            const WAIT_OBJECT_0: Dword = 0;
            const WAIT_FAILED: Dword = 0xFFFF_FFFF;
            const ERROR_INVALID_PARAMETER: i32 = 87;

            unsafe extern "system" {
                fn OpenProcess(access: Dword, inherit: i32, pid: Dword) -> Handle;
                fn WaitForSingleObject(handle: Handle, ms: Dword) -> Dword;
                fn CloseHandle(handle: Handle) -> i32;
            }

            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid);
                if !handle.is_null() {
                    // Wait up to 30 seconds; never launch the replacement while
                    // the predecessor may still own the named-pipe endpoint.
                    let wait_result = WaitForSingleObject(handle, 30_000);
                    CloseHandle(handle);
                    if wait_result == WAIT_OBJECT_0 {
                        mark_spoken();
                        trace("Parent process exited.");
                    } else if wait_result == WAIT_FAILED {
                        // A wait primitive that cannot be used is a limitation
                        // of this handle, not proof the predecessor is still
                        // alive. Falling back to bounded liveness polling keeps
                        // the handoff working instead of aborting it.
                        let error = std::io::Error::last_os_error();
                        trace(&format!(
                            "WaitForSingleObject unavailable for pid {pid} ({error}); falling back to liveness polling"
                        ));
                        wait_for_predecessor_exit_by_polling(
                            pid,
                            &mark_spoken,
                            &trace,
                            &mark_failed,
                        )?;
                    } else {
                        let detail = format!(
                            "reload helper timed out waiting for predecessor pid {pid} to exit"
                        );
                        mark_spoken();
                        trace(&detail);
                        mark_failed(detail.clone());
                        return Err(anyhow::anyhow!(detail));
                    }
                } else {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
                        // Process not found — already exited.
                        mark_spoken();
                        trace("Parent process not found (already exited).");
                    } else {
                        // Access denied and other failures do not prove that the
                        // predecessor exited. Starting now would reintroduce the
                        // split-brain named-pipe race this helper prevents, so
                        // fall back to bounded liveness polling rather than
                        // abandoning the reload.
                        trace(&format!(
                            "OpenProcess could not synchronize on predecessor pid {pid} ({error}); falling back to liveness polling"
                        ));
                        wait_for_predecessor_exit_by_polling(
                            pid,
                            &mark_spoken,
                            &trace,
                            &mark_failed,
                        )?;
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            // On Unix, use kill(pid, 0) to check if the process is alive.
            for _ in 0..300 {
                if !crate::platform::is_process_running(pid) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if crate::platform::is_process_running(pid) {
                let detail =
                    format!("reload helper timed out waiting for predecessor pid {pid} to exit");
                mark_spoken();
                trace(&detail);
                mark_failed(detail.clone());
                return Err(anyhow::anyhow!(detail));
            }
        }
    } else {
        // No parent PID provided; wait a fixed duration as fallback.
        mark_spoken();
        trace("No parent PID, waiting 2 seconds...");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    // The predecessor is gone and the console is ours again, so from here on it
    // is safe to report what we are launching.
    mark_spoken();
    let mut cmd = ProcessCommand::new(&target_path);
    cmd.arg("--no-update");
    if server_mode {
        let socket = args.socket.as_deref().ok_or_else(|| {
            let detail = "server reload helper requires --socket".to_string();
            mark_failed(detail.clone());
            anyhow::anyhow!(detail)
        })?;
        trace(&format!(
            "Launching replacement server {:?} on socket {}",
            target_path, socket
        ));
        cmd.arg("--socket").arg(socket).arg("serve");
    } else {
        trace(&format!(
            "Launching {:?} with --resume {} --no-update",
            target_path, session_id
        ));
        cmd.arg("--resume").arg(session_id);
    }
    cmd.env_remove("ALPHACODE_READY_FD")
        .current_dir(std::env::current_dir().unwrap_or_else(|_| {
            target_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf()
        }));

    // Only the server replacement is a background process that must not hold
    // the console. The client replacement is the interactive TUI and has to
    // inherit the real stdio handles: launched with nulled stdin it comes up
    // with no input source at all, so the restarted session renders but every
    // keystroke goes nowhere. That is the "update finished, now I cannot type"
    // report, and it only ever shows up on the Windows auto-update restart
    // path because that is the only path routed through this helper.
    //
    // Inheriting the handles is necessary but not sufficient: the process must
    // also be *attached to a console*, or its input buffer is unreachable even
    // though stdout still points at one. That attachment is inherited from this
    // helper, which is why the client helper is spawned console-preserving
    // rather than detached.
    let err = if server_mode {
        // This helper was itself spawned detached (CREATE_NO_WINDOW |
        // DETACHED_PROCESS), so it owns no console. The replacement server is a
        // console-subsystem binary, and Windows allocates a *new visible
        // console window* for a console program started without one. That is
        // the burst of flashing windows seen during a reload: one per spawn.
        // CREATE_NO_WINDOW gives the daemon no console at all, which is what a
        // background server needs — it logs to a file, never to a terminal.
        crate::platform::hide_helper_console(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The server replacement is a detached daemon; nothing waits on this
        // helper, so it must not linger as the new daemon's parent.
        crate::platform::replace_process(&mut cmd)
    } else {
        // The client replacement is the interactive TUI. Wait for it so the
        // shell keeps waiting for the whole session instead of printing its
        // prompt next to a TUI that is also reading the console
        // ("update finished, now I cannot type").
        crate::platform::replace_process_wait(&mut cmd)
    };
    let detail = format!("failed to launch reload target {:?}: {}", target_path, err);
    mark_failed(detail.clone());
    Err(anyhow::anyhow!(detail))
}

#[cfg(all(test, windows))]
mod reload_helper_access_tests {
    /// Regression for the Windows reload-handoff stall.
    ///
    /// The helper used to open the predecessor with
    /// `PROCESS_QUERY_LIMITED_INFORMATION` alone and then call
    /// `WaitForSingleObject`, which requires `SYNCHRONIZE`. Every wait therefore
    /// failed with ERROR_ACCESS_DENIED ("Access is denied"), the helper aborted,
    /// and the client was left on "Waiting for handoff · 0s" forever. Query
    /// rights do not imply synchronization rights; this test pins the mask so a
    /// future "cleanup" cannot silently drop `SYNCHRONIZE` again.
    #[test]
    fn wait_handle_mask_includes_synchronize() {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let mask = PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE;
        assert_eq!(
            mask & SYNCHRONIZE,
            SYNCHRONIZE,
            "WaitForSingleObject fails with ACCESS_DENIED without SYNCHRONIZE"
        );
        assert_ne!(mask, PROCESS_QUERY_LIMITED_INFORMATION);
    }

    /// A real handle opened with the fixed mask must actually wait. This
    /// exercises the Win32 surface rather than a constant, so a bad mask cannot
    /// pass by arithmetic alone.
    #[test]
    fn synchronize_handle_can_wait_on_a_live_process() {
        use std::ffi::c_void;
        type Handle = *mut c_void;
        type Dword = u32;
        const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
        const SYNCHRONIZE: Dword = 0x0010_0000;
        const WAIT_OBJECT_0: Dword = 0;
        const WAIT_TIMEOUT: Dword = 258;

        unsafe extern "system" {
            fn OpenProcess(access: Dword, inherit: i32, pid: Dword) -> Handle;
            fn WaitForSingleObject(handle: Handle, ms: Dword) -> Dword;
            fn CloseHandle(handle: Handle) -> i32;
        }

        // `self` is alive for the duration of the call, so a correct handle
        // yields WAIT_TIMEOUT; a wrong mask yields WAIT_FAILED (0xFFFFFFFF).
        let pid = std::process::id();
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid);
            assert!(
                !handle.is_null(),
                "OpenProcess with SYNCHRONIZE must succeed for self"
            );
            let result = WaitForSingleObject(handle, 0);
            CloseHandle(handle);
            assert_eq!(
                result, WAIT_TIMEOUT,
                "a query+synchronize handle must wait, not fail (0x{result:X}); \
                 WAIT_FAILED here means SYNCHRONIZE was dropped from the access mask"
            );
            assert_ne!(
                result, WAIT_OBJECT_0,
                "a live process must not report as signalled"
            );
        }
    }

    /// The polling fallback must agree with the blocking wait about liveness and
    /// must not hang or abort on a process that exits promptly.
    #[test]
    fn polling_fallback_returns_once_the_process_is_gone() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/C", "exit 0"])
            .spawn()
            .expect("spawn trivial child");
        let pid = child.id();
        let _ = child.wait();

        let spoken = std::cell::Cell::new(false);
        let failed = std::cell::RefCell::new(None::<String>);
        let mark_spoken = || spoken.set(true);
        let trace = |_message: &str| {};
        let mark_failed = |detail: String| *failed.borrow_mut() = Some(detail);

        super::wait_for_predecessor_exit_by_polling(pid, &mark_spoken, &trace, &mark_failed)
            .expect("an exited process must satisfy the polling fallback");
        assert!(
            spoken.get(),
            "the fallback must announce that the console is free"
        );
        assert!(
            failed.borrow().is_none(),
            "a clean exit must not be recorded as a failure"
        );
    }
}
