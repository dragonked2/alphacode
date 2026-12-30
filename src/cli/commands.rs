#![cfg_attr(test, allow(clippy::await_holding_lock))]

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};

use crate::{browser, gateway, memory, session, storage, tui};

use super::{output::terminal_title, terminal::init_tui_runtime};

mod bugbounty;
mod menubar;
mod provider_setup;
mod report_info;
mod restart;
mod session_platform;

pub(crate) use session_platform::{
    run_session_export_command, run_session_fork_command, run_session_import_command,
    run_session_search_command,
};

pub(crate) use bugbounty::run as run_bugbounty_command;

pub(crate) use super::auth_test::run_post_login_validation;
pub use super::auth_test::{
    run_auth_test_command, run_auth_test_context_audit_command, run_auth_test_coverage_command,
};
pub use menubar::{ensure_menubar_helper_running, run_menubar_command};
pub(crate) use provider_setup::run_provider_keys_command;
pub(crate) use provider_setup::{ProviderAddOptions, run_provider_add_command};
pub use restart::{
    maybe_run_pending_restart_restore_on_startup, run_restart_clear_command,
    run_restart_restore_command, run_restart_save_command, run_restart_status_command,
};

pub enum AmbientSubcommand {
    Status,
    Log,
    Trigger,
    Stop,
    RunVisible,
}

pub enum CloudSubcommand {
    Sessions(CloudSessionsSubcommand),
}

pub enum CloudSessionsSubcommand {
    Configure {
        api_base: Option<String>,
        api_token: Option<String>,
        api_token_env: Option<String>,
        api_token_id: Option<String>,
        user_id: Option<String>,
        helper: Option<String>,
        clear: bool,
    },
    Status {
        json: bool,
    },
    Upload {
        session_file: String,
        raw: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    UploadLatest {
        sessions_dir: String,
        raw: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    Sync {
        sessions_dir: Option<String>,
        since_days: Option<u64>,
        all: bool,
        max: usize,
        min_interval_mins: Option<u64>,
        raw: bool,
        dry_run: bool,
        force: bool,
        json: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    List {
        limit: usize,
        json: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    Verify {
        session_id: String,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    Dashboard {
        limit: usize,
        output: Option<String>,
        open: bool,
        with_view: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
    View {
        session_id: String,
        format: String,
        output: Option<String>,
        open: bool,
        user_id: String,
        profile: Option<String>,
        region: Option<String>,
        helper: Option<String>,
    },
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CloudSessionsConfig {
    api_base: Option<String>,
    api_token: Option<String>,
    api_token_id: Option<String>,
    helper: Option<String>,
    user_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct CloudSessionsConfigStatus {
    path: String,
    exists: bool,
    api_base: Option<String>,
    api_token_configured: bool,
    api_token_id: Option<String>,
    helper: Option<String>,
    user_id: Option<String>,
}

/// Note this is `async`: `run_main` is itself `async`, so it runs on a tokio
/// worker with the runtime already entered. A `tokio::runtime::Runtime::new()
/// .block_on(..)` here would panic with "Cannot start a runtime from within a
/// runtime" — the nested-runtime panic — the moment `alphacode plugin install
/// --git` was invoked. Awaiting the future directly is the fix.
pub(crate) async fn run_plugin_command(cmd: super::args::PluginCommand) -> Result<()> {
    use super::args::PluginCommand;
    match cmd {
        PluginCommand::List { json } => {
            let plugins = crate::alphacode_app_core::plugin::list_plugins()?;
            if json {
                let data: Vec<_> = plugins
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "name": p.manifest.name,
                            "version": p.manifest.version,
                            "description": p.manifest.description,
                            "author": p.manifest.author,
                            "skills": p.skill_count,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                print!(
                    "{}",
                    crate::alphacode_app_core::plugin::format_plugin_list(&plugins)
                );
            }
        }
        PluginCommand::Install { path, git, rev } => {
            let result = if git {
                crate::alphacode_app_core::plugin::install_plugin_from_git_revision(
                    &path,
                    rev.as_deref(),
                )
                .await?
            } else {
                let source = std::path::Path::new(&path);
                if !source.exists() {
                    anyhow::bail!("Path does not exist: {}", path);
                }
                crate::alphacode_app_core::plugin::install_plugin(source)?
            };
            println!(
                "Installed plugin '{}' v{}",
                result.plugin.manifest.name, result.plugin.manifest.version
            );
            if !result.skills_added.is_empty() {
                println!(
                    "Added {} skills: {}",
                    result.skills_added.len(),
                    result.skills_added.join(", ")
                );
            }
        }
        PluginCommand::Remove { name } => {
            let info = crate::alphacode_app_core::plugin::remove_plugin(&name)?;
            println!(
                "Removed plugin '{}' v{}",
                info.manifest.name, info.manifest.version
            );
        }
        PluginCommand::Info { name } => {
            let plugin = crate::alphacode_app_core::plugin::get_plugin(&name)?;
            print!(
                "{}",
                crate::alphacode_app_core::plugin::format_plugin_info(&plugin)
            );
        }
    }
    Ok(())
}

struct CloudSessionsSyncRequest {
    sessions_dir: Option<String>,
    since_days: Option<u64>,
    all: bool,
    max: usize,
    min_interval_mins: Option<u64>,
    raw: bool,
    dry_run: bool,
    force: bool,
    json: bool,
    user_id: String,
    profile: Option<String>,
    region: Option<String>,
    helper: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct CloudSessionsSyncState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_sync_at: Option<String>,
    #[serde(default)]
    sessions: std::collections::BTreeMap<String, CloudSessionsSyncRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudSessionsSyncRecord {
    sha256: String,
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified_unix: Option<i64>,
    uploaded_at: String,
}

#[derive(Debug, Serialize)]
struct CloudSessionsSyncEntry {
    session_id: String,
    path: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct CloudSessionsSyncReport {
    sessions_dir: String,
    dry_run: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    throttled: bool,
    scanned: usize,
    uploaded: usize,
    skipped_unchanged: usize,
    failed: usize,
    reached_max: bool,
    entries: Vec<CloudSessionsSyncEntry>,
}

struct SyncCandidate {
    session_id: String,
    path: PathBuf,
    size: u64,
    modified_unix: Option<i64>,
}

struct CloudSessionsDashboardRequest {
    limit: usize,
    output: Option<String>,
    open: bool,
    with_view: bool,
    user_id: String,
    profile: Option<String>,
    region: Option<String>,
    helper: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct CloudSessionListItem {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    short_name: Option<String>,
    #[serde(default)]
    message_count: Option<serde_json::Value>,
    #[serde(default)]
    uploaded_at: Option<String>,
}

pub(crate) fn run_schedule_command(cmd: super::args::ScheduleCommand) -> Result<()> {
    use super::args::ScheduleCommand;
    use crate::ambient::{AmbientManager, Priority, ScheduleRequest, ScheduleTarget};
    use chrono::{TimeDelta, Utc};

    let mut manager = AmbientManager::new()?;
    match cmd {
        ScheduleCommand::Create {
            in_minutes,
            at,
            every_minutes,
            prompt_file,
            stdin,
            message,
        } => {
            let prompt = match message {
                Some(message) => message,
                None => super::dispatch::read_run_prompt(prompt_file, stdin)?,
            };
            anyhow::ensure!(!prompt.trim().is_empty(), "The task prompt is empty");
            let now = Utc::now();
            let wake_at = match at {
                Some(at) => chrono::DateTime::parse_from_rfc3339(&at)
                    .context("--at requires an RFC 3339 timestamp with an explicit offset")?
                    .with_timezone(&Utc),
                None => {
                    let minutes = in_minutes
                        .or(every_minutes)
                        .context("Specify when the first run is due")?;
                    now + TimeDelta::minutes(i64::from(minutes.get()))
                }
            };
            anyhow::ensure!(wake_at > now, "The first run must be in the future");
            let workspace = std::env::current_dir()?
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("The workspace path must be valid Unicode"))?;
            let id = manager.schedule_with_interval(
                ScheduleRequest {
                    wake_in_minutes: None,
                    wake_at: Some(wake_at),
                    context: prompt,
                    priority: Priority::Normal,
                    target: ScheduleTarget::Workspace,
                    created_by_session: String::new(),
                    working_dir: Some(workspace),
                    task_description: None,
                    relevant_files: Vec::new(),
                    git_branch: None,
                    additional_context: None,
                },
                every_minutes,
            )?;
            println!("Scheduled {id} for {}", wake_at.to_rfc3339());
        }
        ScheduleCommand::List { json } => {
            let mut items: Vec<_> = manager.queue().items().iter().collect();
            items.sort_by_key(|item| (item.paused, item.scheduled_for));
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if items.is_empty() {
                println!("No scheduled jobs.");
            } else {
                for item in items {
                    let status = if item.paused { "paused" } else { "active" };
                    let recurrence = item.repeat_every_minutes.map_or_else(
                        || "once".to_string(),
                        |minutes| {
                            format!(
                                "every {}",
                                crate::ambient::format_minutes_human(minutes.get())
                            )
                        },
                    );
                    let prompt = item.task_description.as_deref().unwrap_or(&item.context);
                    let preview =
                        crate::util::truncate_str(prompt.lines().next().unwrap_or_default(), 90);
                    println!(
                        "{}  {}  {}  {}  {}",
                        item.id,
                        status,
                        item.scheduled_for.to_rfc3339(),
                        recurrence,
                        preview
                    );
                }
            }
        }
        ScheduleCommand::Pause { id } => {
            manager
                .pause_schedule(&id, true)?
                .with_context(|| format!("Schedule {id} was not found"))?;
            println!("Paused future runs of {id}");
        }
        ScheduleCommand::Resume { id } => {
            manager
                .pause_schedule(&id, false)?
                .with_context(|| format!("Schedule {id} was not found"))?;
            println!("Resumed {id}");
        }
        ScheduleCommand::Cancel { id } => {
            manager
                .cancel_schedule(&id)?
                .with_context(|| format!("Schedule {id} was not found"))?;
            println!("Cancelled future runs of {id}");
        }
    }
    Ok(())
}

pub async fn run_ambient_command(cmd: AmbientSubcommand) -> Result<()> {
    if let AmbientSubcommand::RunVisible = cmd {
        return run_ambient_visible().await;
    }

    let debug_cmd = match cmd {
        AmbientSubcommand::Status => "ambient:status",
        AmbientSubcommand::Log => "ambient:log",
        AmbientSubcommand::Trigger => "ambient:trigger",
        AmbientSubcommand::Stop => "ambient:stop",
        AmbientSubcommand::RunVisible => unreachable!(),
    };

    super::debug::run_debug_command(debug_cmd, "", None, None, false).await
}

pub async fn run_transcript_command(
    text: Option<String>,
    mode: crate::protocol::TranscriptMode,
    session: Option<String>,
) -> Result<()> {
    let text = if let Some(text) = text {
        text
    } else {
        let mut stdin = String::new();
        std::io::stdin().read_to_string(&mut stdin)?;
        let trimmed = stdin.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            anyhow::bail!("Provide transcript text as an argument or pipe it via stdin")
        }
        trimmed.to_string()
    };

    let mut client = crate::alphacode_app_core::server::Client::connect_debug().await?;
    let request_id = client.send_transcript(&text, mode, session).await?;

    loop {
        match client.read_event().await? {
            crate::protocol::ServerEvent::Ack { id } if id == request_id => {}
            crate::protocol::ServerEvent::Done { id } if id == request_id => return Ok(()),
            crate::protocol::ServerEvent::Error { id, message, .. } if id == request_id => {
                anyhow::bail!(message)
            }
            _ => {}
        }
    }
}

pub async fn run_dictate_command(type_output: bool) -> Result<()> {
    let run = crate::dictation::run_configured().await?;

    if type_output {
        crate::dictation::type_text(&run.text)
    } else {
        run_transcript_command(Some(run.text), run.mode, None).await
    }
}

#[derive(Serialize)]
struct SessionRenameOutput {
    session_id: String,
    display_name: String,
    title: Option<String>,
    cleared: bool,
}

pub fn run_session_rename_command(
    session_ref: &str,
    name: Option<&str>,
    clear: bool,
    json: bool,
) -> Result<()> {
    let resolved_id = session::find_session_by_name_or_id(session_ref)?;
    let mut session = session::Session::load(&resolved_id)?;

    if clear {
        session.rename_title(None);
    } else {
        let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) else {
            anyhow::bail!("Provide a session name or use --clear");
        };
        session.rename_title(Some(name.to_string()));
    }

    session.save()?;
    crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();

    let output = SessionRenameOutput {
        session_id: session.id.clone(),
        display_name: session.display_name().to_string(),
        title: session.display_title().map(ToOwned::to_owned),
        cleared: clear,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else if clear {
        println!(
            "Cleared custom name for session {} ({}).",
            output.display_name, output.session_id
        );
    } else if let Some(title) = output.title.as_deref() {
        println!(
            "Renamed session {} ({}) to \"{}\".",
            output.display_name, output.session_id, title
        );
    }

    Ok(())
}

async fn run_ambient_visible() -> Result<()> {
    use crate::alphacode_app_core::ambient::VisibleCycleContext;

    let context = VisibleCycleContext::load().map_err(|e| {
        anyhow::anyhow!(
            "Failed to load visible cycle context: {}\nIs the ambient runner running?",
            e
        )
    })?;

    let (provider, registry) = super::provider_init::init_provider_and_registry(
        &super::provider_init::ProviderChoice::Auto,
        None,
    )
    .await?;

    registry.register_ambient_tools().await;

    let safety = std::sync::Arc::new(crate::safety::SafetySystem::new());
    crate::tool::ambient::init_safety_system(safety);

    let (terminal, tui_runtime) = init_tui_runtime()?;

    let mut app = tui::App::new(provider, registry);
    app.set_ambient_mode(context.system_prompt, context.initial_message);

    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::SetTitle(terminal_title("🤖 alphacode ambient cycle"))
    );

    let result = app.run(terminal).await;

    tui_runtime.finish(true);

    if let Some(cycle_result) = crate::tool::ambient::take_cycle_result() {
        let result_path = VisibleCycleContext::result_path()?;
        crate::storage::write_json(&result_path, &cycle_result)?;
        eprintln!("Ambient cycle result saved.");
    }

    result?;
    Ok(())
}

pub enum MemorySubcommand {
    List {
        scope: String,
        tag: Option<String>,
    },
    Search {
        query: String,
        semantic: bool,
    },
    Export {
        output: String,
        scope: String,
    },
    Import {
        input: String,
        scope: String,
        overwrite: bool,
    },
    Stats,
    ClearTest,
}

pub fn run_memory_command(cmd: MemorySubcommand) -> Result<()> {
    use memory::{MemoryEntry, MemoryManager};

    let manager = MemoryManager::new();

    match cmd {
        MemorySubcommand::List { scope, tag } => {
            let mut all_memories: Vec<MemoryEntry> = Vec::new();

            if (scope == "all" || scope == "project")
                && let Ok(graph) = manager.load_project_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }
            if (scope == "all" || scope == "global")
                && let Ok(graph) = manager.load_global_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }

            if let Some(tag_filter) = tag {
                all_memories.retain(|m| m.tags.contains(&tag_filter));
            }

            all_memories.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

            if all_memories.is_empty() {
                println!("No memories found.");
            } else {
                println!("Found {} memories:\n", all_memories.len());
                for entry in &all_memories {
                    let tags_str = if entry.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", entry.tags.join(", "))
                    };
                    let conf = entry.effective_confidence();
                    println!(
                        "- [{}] {}{}\n  id: {} (conf: {:.0}%, accessed: {}x)",
                        entry.category,
                        entry.content,
                        tags_str,
                        entry.id,
                        conf * 100.0,
                        entry.access_count
                    );
                    println!();
                }
            }
        }

        MemorySubcommand::Search { query, semantic } => {
            if semantic {
                match manager.find_similar(&query, 0.3, 20) {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!(
                                "Found {} memories matching '{}' (semantic):\n",
                                results.len(),
                                query
                            );
                            for (entry, score) in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                println!(
                                    "- [{}] {}{}\n  id: {} (score: {:.0}%)",
                                    entry.category,
                                    entry.content,
                                    tags_str,
                                    entry.id,
                                    score * 100.0
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Search failed: {}", e);
                    }
                }
            } else {
                match manager.search(&query) {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!(
                                "Found {} memories matching '{}' (keyword):\n",
                                results.len(),
                                query
                            );
                            for entry in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                println!(
                                    "- [{}] {}{}\n  id: {}",
                                    entry.category, entry.content, tags_str, entry.id
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Search failed: {}", e);
                    }
                }
            }
        }

        MemorySubcommand::Export { output, scope } => {
            let mut all_memories: Vec<memory::MemoryEntry> = Vec::new();

            if (scope == "all" || scope == "project")
                && let Ok(graph) = manager.load_project_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }
            if (scope == "all" || scope == "global")
                && let Ok(graph) = manager.load_global_graph()
            {
                all_memories.extend(graph.all_memories().cloned());
            }

            let json = serde_json::to_string_pretty(&all_memories)?;
            std::fs::write(&output, json)?;
            println!("Exported {} memories to {}", all_memories.len(), output);
        }

        MemorySubcommand::Import {
            input,
            scope,
            overwrite,
        } => {
            let content = std::fs::read_to_string(&input)?;
            let memories: Vec<memory::MemoryEntry> = serde_json::from_str(&content)?;

            let mut imported = 0;
            let mut skipped = 0;

            for entry in memories {
                let result = if scope == "global" {
                    if !overwrite
                        && let Ok(graph) = manager.load_global_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_global(entry)
                } else {
                    if !overwrite
                        && let Ok(graph) = manager.load_project_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_project(entry)
                };

                if result.is_ok() {
                    imported += 1;
                }
            }

            println!("Imported {} memories ({} skipped)", imported, skipped);
        }

        MemorySubcommand::Stats => {
            let mut project_count = 0;
            let mut global_count = 0;
            let mut total_tags = std::collections::HashSet::new();
            let mut categories: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();

            if let Ok(graph) = manager.load_project_graph() {
                project_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            if let Ok(graph) = manager.load_global_graph() {
                global_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            println!("Memory Statistics:");
            println!("  Project memories: {}", project_count);
            println!("  Global memories:  {}", global_count);
            println!("  Total:            {}", project_count + global_count);
            println!("  Unique tags:      {}", total_tags.len());
            println!("\nBy category:");
            for (cat, count) in &categories {
                println!("  {}: {}", cat, count);
            }
        }

        MemorySubcommand::ClearTest => {
            let test_dir = storage::alphacode_dir()?.join("memory").join("test");
            if test_dir.exists() {
                let count = std::fs::read_dir(&test_dir)?.count();
                std::fs::remove_dir_all(&test_dir)?;
                println!("Cleared test memory storage ({} files)", count);
            } else {
                println!("Test memory storage is already empty");
            }
        }
    }

    Ok(())
}

pub fn run_pair_command(list: bool, revoke: Option<String>) -> Result<()> {
    let mut registry = gateway::DeviceRegistry::load();

    if list {
        if registry.devices.is_empty() {
            eprintln!("No paired devices.");
        } else {
            let bold = super::output::style("\x1b[1m");
            let cyan = super::output::style("\x1b[36m");
            let reset = super::output::style("\x1b[0m");
            eprintln!("{bold}Paired devices:{reset}\n");
            for device in &registry.devices {
                let last_seen = &device.last_seen;
                eprintln!("  {cyan}{}{reset}  ({})", device.name, device.id);
                eprintln!("    Paired: {}  Last seen: {}", device.paired_at, last_seen);
                if let Some(ref apns) = device.apns_token {
                    eprintln!("    APNs: {}...", &apns[..apns.len().min(16)]);
                }
                eprintln!();
            }
        }
        return Ok(());
    }

    if let Some(ref target) = revoke {
        let before = registry.devices.len();
        registry
            .devices
            .retain(|d| d.id != *target && d.name != *target);
        if registry.devices.len() < before {
            registry.save()?;
            eprintln!(
                "{}✓{} Revoked device: {}",
                super::output::style("\x1b[32m"),
                super::output::style("\x1b[0m"),
                target
            );
        } else {
            eprintln!(
                "{}✗{} No device found matching: {}",
                super::output::style("\x1b[31m"),
                super::output::style("\x1b[0m"),
                target
            );
        }
        return Ok(());
    }

    let gw_config = &crate::config::config().gateway;

    if !gw_config.enabled {
        eprintln!(
            "{}⚠{}  Gateway is disabled. Enable it in ~/.alphacode/config.toml:\n",
            super::output::style("\x1b[33m"),
            super::output::style("\x1b[0m"),
        );
        let dim = super::output::style("\x1b[2m");
        let reset = super::output::style("\x1b[0m");
        eprintln!("    {dim}[gateway]{reset}");
        eprintln!("    {dim}enabled = true{reset}");
        eprintln!("    {dim}port = {}{reset}\n", gw_config.port);
        eprintln!("  Then restart the alphacode server.\n");
    }

    let code = registry.generate_pairing_code();
    let connect_host = resolve_connect_host(&gw_config.bind_addr);
    let pair_uri = format!(
        "alphacode://pair?host={}&port={}&code={}",
        connect_host, gw_config.port, code
    );

    eprintln!();
    eprintln!(
        "  {}Scan with the alphacode iOS app:{}\n",
        super::output::style("\x1b[1m"),
        super::output::style("\x1b[0m")
    );
    match crate::login_qr::render_unicode_qr(&pair_uri) {
        Ok(qr) => {
            for line in qr.lines() {
                eprintln!("  {line}");
            }
        }
        Err(_) => eprintln!(
            "  {}(QR code generation failed){}",
            super::output::style("\x1b[33m"),
            super::output::style("\x1b[0m")
        ),
    }
    eprintln!();
    eprintln!(
        "  Pairing code:  {}{} {}{}   {}(expires in 5 minutes){}",
        super::output::style("\x1b[1;37m"),
        &code[..3],
        &code[3..],
        super::output::style("\x1b[0m"),
        super::output::style("\x1b[2m"),
        super::output::style("\x1b[0m")
    );
    let resolved_hint = format!("{}:{}", connect_host, gw_config.port);
    let bind_hint = format!("{}:{}", gw_config.bind_addr, gw_config.port);
    eprintln!(
        "  Connect host:  {}{}{}",
        super::output::style("\x1b[36m"),
        resolved_hint,
        super::output::style("\x1b[0m")
    );
    if connect_host != gw_config.bind_addr {
        eprintln!(
            "  Bind address:  {}{}{}",
            super::output::style("\x1b[2m"),
            bind_hint,
            super::output::style("\x1b[0m")
        );
    }

    if connect_host == gateway::UNKNOWN_CONNECT_HOST {
        eprintln!(
            "\n  {}Tip:{} set ALPHACODE_GATEWAY_HOST to your reachable Tailscale hostname.",
            super::output::style("\x1b[33m"),
            super::output::style("\x1b[0m")
        );
    }

    if (gw_config.bind_addr.as_str(), gw_config.port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .is_none()
    {
        eprintln!(
            "  {}Warning:{} gateway bind address appears invalid: {}",
            super::output::style("\x1b[33m"),
            super::output::style("\x1b[0m"),
            bind_hint
        );
    }
    eprintln!();

    Ok(())
}

pub use gateway::{detect_tailscale_dns_name, parse_tailscale_dns_name, resolve_connect_host};

pub async fn run_browser(action: &str) -> Result<()> {
    match action {
        "setup" => browser::run_setup_command().await?,
        "status" => {
            let status = browser::ensure_browser_ready_noninteractive().await?;
            println!("Browser automation");
            println!("  backend: {}", status.backend);
            println!("  browser: {}", status.browser);
            println!(
                "  binary: {}",
                if status.binary_installed {
                    "installed"
                } else {
                    "missing"
                }
            );
            println!(
                "  setup: {}",
                if status.setup_complete {
                    "complete"
                } else {
                    "not complete"
                }
            );
            println!(
                "  bridge: {}",
                if status.responding {
                    "responding"
                } else {
                    "not responding"
                }
            );
            println!(
                "  compatibility: {}",
                if status.compatible {
                    "ok"
                } else {
                    "extension/bridge mismatch"
                }
            );
            if !status.missing_actions.is_empty() {
                println!("  missing actions: {}", status.missing_actions.join(", "));
            }

            if status.ready {
                println!("\nBuilt-in browser tool is ready.");
            } else if status.responding && !status.compatible {
                println!(
                    "\nThe browser bridge is connected, but the installed Firefox extension is out of date for this alphacode build. Run `alphacode browser setup` to repair or update it."
                );
            } else {
                println!("\nRun `alphacode browser setup` to install or repair it.");
            }
        }
        other => {
            eprintln!("Unknown browser action: {}", other);
            eprintln!("Available: setup, status");
            std::process::exit(1);
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct ModelListReport {
    provider: String,
    selected_model: String,
    models: Vec<String>,
    routes: Vec<ModelListRouteReport>,
    /// Models discovered on local runtimes (Ollama / LM Studio /
    /// llama.cpp); additive and omitted when none answered.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    local_models: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ModelListRouteReport {
    provider: String,
    model: String,
    method: String,
    available: bool,
}

/// Headless output contract version for `alphacode run --json` and
/// the lifecycle events of `--ndjson` (`start`/`done`/`error`).
/// Additive fields do not bump it; removing/renaming a field or
/// changing a type does. Consumers should key on `status` and
/// `error.code`, not on message text.
const HEADLESS_SCHEMA_VERSION: u32 = 1;

/// Stable error object in headless output. `code` is the machine
/// contract (`stall` | `run_failed`); `message` is for humans and
/// may change; `retryable` says whether re-running the same command
/// could plausibly succeed (a transport stall) or not.
#[derive(Debug, Serialize)]
struct HeadlessError {
    code: &'static str,
    message: String,
    retryable: bool,
}

/// `alphacode run --json` report. Same keys on success and failure:
/// `status` is `completed` or `failed`, `error` is null or a
/// [`HeadlessError`], and fields unknown because the run failed
/// before they existed (session/provider/usage) are null rather
/// than absent — a parser never needs two shapes.
#[derive(Debug, Serialize)]
struct RunCommandReport {
    schema_version: u32,
    status: &'static str,
    session_id: Option<String>,
    provider: Option<String>,
    text: String,
    usage: Option<crate::agent::TokenUsage>,
    error: Option<HeadlessError>,
    /// Where the durable run record lives, when supervision was able to
    /// create one. A supervising caller (a CI wrapper, a harness, an
    /// editor) otherwise has to derive the path from the session id and
    /// the config directory; naming it here keeps that path an output of
    /// the run instead of a private convention.
    #[serde(skip_serializing_if = "Option::is_none")]
    run_record: Option<String>,
}

#[derive(Debug, Default)]
struct NdjsonRunState {
    text: String,
    session_id: Option<String>,
    upstream_provider: Option<String>,
    connection_type: Option<String>,
    connection_phase: Option<String>,
    status_detail: Option<String>,
    usage: crate::agent::TokenUsage,
}

pub fn run_auth_status_command(emit_json: bool) -> Result<()> {
    report_info::run_auth_status_command(emit_json)
}

pub async fn run_auth_doctor_command(
    provider_arg: Option<&str>,
    validate: bool,
    emit_json: bool,
) -> Result<()> {
    report_info::run_auth_doctor_command(provider_arg, validate, emit_json).await
}

pub fn run_provider_list_command(emit_json: bool) -> Result<()> {
    report_info::run_provider_list_command(emit_json)
}

pub async fn run_provider_current_command(
    choice: &super::provider_init::ProviderChoice,
    model: Option<&str>,
    emit_json: bool,
) -> Result<()> {
    report_info::run_provider_current_command(choice, model, emit_json).await
}

pub fn run_version_command(emit_json: bool) -> Result<()> {
    report_info::run_version_command(emit_json)
}

pub async fn run_usage_command(emit_json: bool) -> Result<()> {
    report_info::run_usage_command(emit_json).await
}

/// Default cap on total turns (the initial turn plus auto-poke follow-ups)
/// for a headless `alphacode run` when `ALPHACODE_RUN_AUTO_POKE_MAX_TURNS`
/// is unset. Previously the run loops had no default cap at all and poked
/// indefinitely while any todo stayed incomplete; the TUI bounds
/// self-continuation with a no-progress budget, and the run loops now carry
/// both budgets (see `MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES`).
// Long repository tasks routinely need more than a few dozen continuation
// turns. Keep a generous safety ceiling by default while retaining the
// environment override for operators who need a tighter request budget.
const DEFAULT_RUN_AUTO_POKE_MAX_TURNS: usize = 100;

/// No-progress budget for headless run auto-poke: after this many
/// consecutive pokes with no todo progress (see
/// [`RunPokeProgressTracker`]) the run rotates once to the next
/// unfinished item, and a second exhausted budget stops it as futile.
/// Small on purpose: each poke is a full extra turn, and a stuck set
/// that survives a rotation is not going to move on poke nine.
const MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES: usize = 3;

/// Hard cap on completion-confidence pokes per user request in a
/// headless run. Confidence is a self-assessment, not evidence: two
/// chances to produce evidence (or reopen the work) is enough, after
/// which the run ends and reports the unvalidated state instead of
/// re-asking until the score inflates.
const MAX_RUN_CONFIDENCE_POKES: usize = 2;

/// Shared budget for every synthetic continuation a headless run can
/// inject for one user request — incomplete-todo pokes, rotation
/// pokes, gate-digest reminders, confidence pokes, and stall
/// auto-resumes all draw from it. The layers used to carry separate
/// counters (and stall resumes reset them), so a run could loop
/// complete -> summarise -> re-verify far past any single cap. The
/// operator opt-out (`ALPHACODE_RUN_AUTO_POKE_MAX_TURNS=0`) still
/// disables this bound; the confidence cap above does not opt out.
const MAX_RUN_SYNTHETIC_CONTINUATIONS: usize = 24;

/// What the run loop should do after recording an incomplete-todo poke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunPokeVerdict {
    /// Progress is happening (or the streak is young): poke as usual.
    KeepPoking,
    /// The incomplete set has not moved across the whole no-progress
    /// budget, but the run has not yet tried changing *what* it is
    /// poking about: send one rotation poke — park the current line
    /// with a recorded reason and move to the next unfinished item —
    /// instead of stopping. Rotation is offered once per user request.
    Rotate,
    /// No movement, and the rotation poke already failed to move
    /// anything: further pokes are futile, stop.
    Futile,
}

/// Tracks todo progress across consecutive auto-poke follow-ups in a
/// headless run.
///
/// Progress means movement *toward completion*: the completed set
/// grew, or the incomplete set strictly shrank (an item completed or
/// cancelled). Token growth is deliberately not progress — every poke
/// turn burns tokens whether or not anything was finished, so the old
/// "tokens grew, therefore working" test made futility unreachable
/// and a stuck run poked until the turn ceiling. Adding or renaming
/// incomplete items is not progress either; that is the goalposts
/// moving, not the work closing.
///
/// Exhausting the no-progress budget does not stop the run outright:
/// the first exhaustion returns [`RunPokeVerdict::Rotate`], so the
/// loop redirects the agent to the next unfinished item instead of
/// counting the same stuck line toward termination. Only a second
/// exhaustion is futile.
#[derive(Debug, Default)]
struct RunPokeProgressTracker {
    last_incomplete_ids: Option<Vec<String>>,
    last_completed_ids: Vec<String>,
    no_progress_pokes: usize,
    rotation_used: bool,
}

impl RunPokeProgressTracker {
    /// Record a poke issued for `todos` and judge whether the todo
    /// state moved toward completion since the previous poke.
    fn record_incomplete_poke(&mut self, todos: &[crate::todo::TodoItem]) -> RunPokeVerdict {
        let mut incomplete: Vec<String> = todos
            .iter()
            .filter(|todo| todo.status != "completed" && todo.status != "cancelled")
            .map(|todo| todo.id.clone())
            .collect();
        incomplete.sort();
        incomplete.dedup();
        let mut completed: Vec<String> = todos
            .iter()
            .filter(|todo| todo.status == "completed")
            .map(|todo| todo.id.clone())
            .collect();
        completed.sort();
        completed.dedup();

        let progressed = match &self.last_incomplete_ids {
            // First poke of the request: record the baseline.
            None => true,
            Some(last_incomplete) => {
                let completions_grew = completed
                    .iter()
                    .any(|id| !self.last_completed_ids.contains(id));
                let incomplete_shrank = incomplete.len() < last_incomplete.len()
                    && incomplete.iter().all(|id| last_incomplete.contains(id));
                completions_grew || incomplete_shrank
            }
        };
        if progressed {
            self.no_progress_pokes = 0;
        } else {
            self.no_progress_pokes += 1;
        }
        self.last_incomplete_ids = Some(incomplete);
        self.last_completed_ids = completed;

        if self.no_progress_pokes >= MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES {
            if self.rotation_used {
                RunPokeVerdict::Futile
            } else {
                self.rotation_used = true;
                self.no_progress_pokes = 0;
                RunPokeVerdict::Rotate
            }
        } else {
            RunPokeVerdict::KeepPoking
        }
    }

    /// A non-incomplete follow-up (gate digest, confidence summary) means
    /// the run has moved to a different phase; the no-progress streak resets.
    /// The rotation offer is per user request and is not refreshed by a
    /// phase change — otherwise a run could rotate forever.
    fn reset(&mut self) {
        self.last_incomplete_ids = None;
        self.last_completed_ids.clear();
        self.no_progress_pokes = 0;
    }
}

/// Continuation state for one user request in a headless run, shared
/// by every poke layer and carried across stall auto-resumes.
///
/// One instance is created per `alphacode run` invocation and threaded
/// through each attempt, so a stall resume cannot reset the turn
/// count, the synthetic-continuation budget, the confidence-poke cap,
/// or the no-progress tracker — resetting them per attempt was one of
/// the ways a run outlived every individual bound.
#[derive(Debug)]
struct RunPokeState {
    /// Turns completed across all attempts of this request.
    turns_completed: usize,
    /// Synthetic continuations spent (all poke kinds + stall resumes).
    synthetic_spent: usize,
    /// Completion-confidence pokes spent (capped separately, harder).
    confidence_spent: usize,
    /// Shared synthetic budget; `None` is the operator opt-out.
    synthetic_limit: Option<usize>,
    gate_digest_delivered: bool,
    confidence_spike_challenged: bool,
    poke_progress: RunPokeProgressTracker,
}

impl RunPokeState {
    fn new(max_turns: Option<usize>) -> Self {
        Self {
            turns_completed: 0,
            synthetic_spent: 0,
            confidence_spent: 0,
            // The shared budget never exceeds what the turn ceiling
            // already allowed, and never exceeds the constant cap
            // unless the operator explicitly opted out of ceilings.
            synthetic_limit: max_turns
                .map(|max_turns| MAX_RUN_SYNTHETIC_CONTINUATIONS.min(max_turns.saturating_sub(1))),
            gate_digest_delivered: false,
            confidence_spike_challenged: false,
            poke_progress: RunPokeProgressTracker::default(),
        }
    }

    /// Whether one more synthetic continuation fits the shared budget.
    fn synthetic_budget_available(&self) -> bool {
        self.synthetic_limit
            .is_none_or(|limit| self.synthetic_spent < limit)
    }

    /// Spend one unit of the shared budget; false when it is exhausted
    /// (the caller then stops and reports the partial state).
    fn spend_synthetic(&mut self) -> bool {
        if !self.synthetic_budget_available() {
            return false;
        }
        self.synthetic_spent += 1;
        true
    }

    /// Spend one completion-confidence poke: bounded by both the hard
    /// confidence cap and the shared synthetic budget.
    fn spend_confidence_poke(&mut self) -> bool {
        if self.confidence_spent >= MAX_RUN_CONFIDENCE_POKES {
            return false;
        }
        if !self.spend_synthetic() {
            return false;
        }
        self.confidence_spent += 1;
        true
    }
}

/// Run-mode completion-confidence bar, disclosed in the poke text.
/// Deliberately below the shared quality-gate threshold: an honest
/// 80 ("checked the main paths, not every edge") is a finished task
/// with stated limits, not a reason to keep re-asking until the
/// number inflates. Below this, the work is more likely unverified
/// than merely imperfect, so one bounded evidence check is warranted.
const RUN_TODO_CONFIDENCE_THRESHOLD: u8 = 75;

#[derive(Debug)]
enum RunAutoPokeFollowUp {
    Incomplete {
        count: usize,
        message: String,
    },
    ConfidenceSummary {
        total_todos: usize,
        message: String,
        confidence_spike_challenge: bool,
    },
    /// Deferred quality-check reminder for the points this turn flagged and
    /// never resolved. Delivered once, ahead of the confidence summary.
    GateDigest {
        message: String,
    },
}

#[cfg(test)]
#[path = "commands/tests.rs"]
mod tests;

mod cloud_sessions;
pub use cloud_sessions::run_cloud_command;

mod server_commands;
pub use server_commands::run_server_reload_command;
pub use server_commands::run_server_stop_command;

pub(crate) mod route_guard;
mod run_supervisor;

mod single_message;
pub use single_message::run_single_message_command;

mod model_commands;
pub use model_commands::run_model_command;

#[cfg(test)]
pub(crate) use single_message::parse_run_auto_poke_max_turns;

#[cfg(test)]
pub(crate) use single_message::run_command_auto_poke_limit_reached;

#[cfg(test)]
pub(crate) use single_message::build_run_todo_validation_message;
