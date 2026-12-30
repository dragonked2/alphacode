//! `/mode`, `/agent`, and custom slash commands (`.alphacode/commands`).
//!
//! Permission modes are enforced in tool dispatch. This handler is the
//! interactive surface, and it has to reach the process that runs
//! dispatch:
//!
//! * Local TUI: dispatch is in-process, so the policy is installed
//!   directly in the session dispatch-policy registry.
//! * Remote TUI: dispatch runs in the daemon, which may have started
//!   long before `/mode` was typed. Setting
//!   `ALPHACODE_PERMISSION_MODE` in this client process cannot reach
//!   it, so the policy is staged in `app.pending_dispatch_policy` and
//!   sent as a `set_dispatch_policy` request before the next turn.
//!   The env var is still set so a daemon spawned later inherits it.
//!
//! Custom agents (`tools:` / `permissions:` frontmatter) install a
//! one-shot policy for the turn they launch; the daemon (or the local
//! turn-end hook) clears it when that turn finishes. A `model:` on a
//! custom command or agent is switched before the turn runs; if the
//! switch fails the turn is not sent under the wrong model.
//!
//! Custom commands and agents come from `crate::extensibility`; a
//! command whose name collides with a built-in never shadows it
//! because this handler runs after the built-in dispatch table entries
//! that own those names.

use super::{App, DisplayMessage};
use crate::extensibility::{
    CustomAgent, PermissionMode, find_custom_agent, find_custom_command, load_custom_agents,
    load_custom_commands,
};
use std::path::PathBuf;

/// A dispatch policy staged for the daemon (remote TUI). Drained by
/// the remote input path before the turn it belongs to is sent, with
/// `process_remote_followups` as the backstop drain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingDispatchPolicy {
    pub mode: Option<String>,
    pub allowed_tools: Option<Vec<String>>,
    pub one_shot: bool,
    pub clear: bool,
}

impl PendingDispatchPolicy {
    fn sticky(mode: PermissionMode) -> Self {
        Self {
            mode: Some(mode.as_str().to_string()),
            allowed_tools: None,
            one_shot: false,
            clear: false,
        }
    }

    fn clear() -> Self {
        Self {
            mode: None,
            allowed_tools: None,
            one_shot: false,
            clear: true,
        }
    }

    fn one_shot(agent: &CustomAgent) -> Option<Self> {
        if !agent.restricts_dispatch() {
            return None;
        }
        let (mode, tools) = agent.dispatch_restriction();
        Some(Self {
            mode: mode.map(|mode| mode.as_str().to_string()),
            allowed_tools: tools,
            one_shot: true,
            clear: false,
        })
    }
}

/// A turn resolved from `/agent` or a custom command, ready for
/// whichever transport (local loop or daemon) will run it.
pub(super) struct ResolvedExtensibilityTurn {
    pub prompt: String,
    /// Model to switch to before the turn, from command/agent
    /// frontmatter or the `[models]` preference for the agent name.
    pub model: Option<String>,
    pub notice: String,
}

pub(super) enum ExtensibilityOutcome {
    /// Not a `/mode`, `/agent`, or custom command; caller continues.
    NotClaimed,
    /// Claimed and fully handled (display, list, error, `/mode`).
    /// A staged `app.pending_dispatch_policy` may still need sending.
    Handled,
    /// Claimed; run this turn (policy already staged in
    /// `app.pending_dispatch_policy` when the agent restricts).
    Turn(Box<ResolvedExtensibilityTurn>),
}

fn project_dir(app: &App) -> Option<PathBuf> {
    app.session
        .working_dir
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
}

fn slash_rest<'a>(trimmed: &'a str, command: &str) -> Option<&'a str> {
    if trimmed == command {
        return Some("");
    }
    trimmed
        .strip_prefix(command)
        .and_then(|rest| rest.strip_prefix(' '))
        .map(str::trim)
}

/// Per-agent model preference from the `[models]` config table.
fn agent_model_preference(agent_name: &str) -> Option<String> {
    let prefs = crate::alphacode_platform::agent_models::AgentModelPrefs::from_map(
        crate::config::config().models.clone(),
    );
    prefs
        .by_role
        .get(
            &agent_name
                .trim()
                .to_ascii_lowercase()
                .replace(['-', ' '], "_"),
        )
        .cloned()
}

fn restriction_notice(agent: &CustomAgent) -> String {
    if !agent.restricts_dispatch() {
        return String::new();
    }
    let mut parts = Vec::new();
    if let Some(mode) = agent.permission_mode {
        parts.push(format!("permission mode `{}`", mode.as_str()));
    }
    if !agent.tools.is_empty() {
        parts.push(format!("tools restricted to {}", agent.tools.join(", ")));
    }
    format!(" Dispatch-enforced for this turn: {}.", parts.join("; "))
}

/// Resolve `/mode`, `/agent`, or a custom command. Display side
/// effects (lists, errors, mode summary) happen here; turn execution
/// and policy transport belong to the caller, which knows whether
/// dispatch is local or in the daemon.
pub(super) fn resolve_extensibility_command(app: &mut App, trimmed: &str) -> ExtensibilityOutcome {
    if let Some(rest) = slash_rest(trimmed, "/mode").or_else(|| slash_rest(trimmed, "/permissions"))
    {
        return resolve_mode_command(app, rest);
    }
    if let Some(rest) = slash_rest(trimmed, "/agent") {
        return resolve_agent_command(app, rest);
    }
    resolve_custom_command(app, trimmed)
}

fn resolve_mode_command(app: &mut App, rest: &str) -> ExtensibilityOutcome {
    if rest.is_empty() {
        let policy = crate::config::config().permissions.policy();
        let session_mode = crate::tool::session_permission_mode(&app.session.id);
        let effective = session_mode.unwrap_or(policy.mode);
        app.push_display_message(DisplayMessage::system(format!(
            "Permission mode: {} ({}){}\n\
             /mode plan   read-only; edits and shell commands ask first\n\
             /mode build  full tool access\n\
             /mode ask    confirm every mutating or external tool call\n\
             /mode auto   full tool access, never prompt\n\
             /mode reset  back to the config/env policy for this session\n\
             .env reads are denied in every mode unless [permissions] allow_env_read = true.",
            effective.as_str(),
            effective.describe(),
            if session_mode.is_some() {
                " (set for this session)"
            } else {
                ""
            }
        )));
        return ExtensibilityOutcome::Handled;
    }
    if matches!(rest, "reset" | "default" | "clear") {
        crate::alphacode_core::env::remove_var("ALPHACODE_PERMISSION_MODE");
        crate::config::invalidate_config_cache();
        stage_policy(app, PendingDispatchPolicy::clear());
        app.set_status_notice(
            "Permission mode: reset to config/env policy for this session".to_string(),
        );
        return ExtensibilityOutcome::Handled;
    }
    match PermissionMode::parse(rest) {
        Ok(mode) => {
            // For daemons spawned later; the staged policy is what
            // reaches a daemon that is already running.
            crate::alphacode_core::env::set_var("ALPHACODE_PERMISSION_MODE", mode.as_str());
            crate::config::invalidate_config_cache();
            stage_policy(app, PendingDispatchPolicy::sticky(mode));
            app.set_status_notice(format!(
                "Permission mode: {} ({})",
                mode.as_str(),
                mode.describe()
            ));
        }
        Err(err) => {
            app.push_display_message(DisplayMessage::error(err));
        }
    }
    ExtensibilityOutcome::Handled
}

fn resolve_agent_command(app: &mut App, rest: &str) -> ExtensibilityOutcome {
    let project = project_dir(app);
    if rest.is_empty() || rest == "list" {
        let agents = load_custom_agents(project.as_deref());
        if agents.is_empty() {
            app.push_display_message(DisplayMessage::system(
                "No custom agents found. Add markdown definitions in \
                 .alphacode/agents/<name>.md (project) or ~/.alphacode/agents/<name>.md \
                 with frontmatter (description, model, tools, permissions) and a \
                 system-prompt body, then run /agent <name> [task]."
                    .to_string(),
            ));
        } else {
            let mut text = String::from("Custom agents:\n");
            for agent in &agents {
                text.push_str(&format!(
                    "  /agent {} — {}{}\n",
                    agent.name,
                    agent.description,
                    agent
                        .permission_mode
                        .map(|mode| format!(" [{}]", mode.as_str()))
                        .unwrap_or_default()
                ));
            }
            app.push_display_message(DisplayMessage::system(text.trim_end().to_string()));
        }
        return ExtensibilityOutcome::Handled;
    }
    let (name, task) = match rest.split_once(char::is_whitespace) {
        Some((name, task)) => (name, task.trim()),
        None => (rest, ""),
    };
    match find_custom_agent(project.as_deref(), name) {
        Some(agent) => {
            if let Some(policy) = PendingDispatchPolicy::one_shot(&agent) {
                stage_policy(app, policy);
            }
            let model = agent
                .model
                .clone()
                .or_else(|| agent_model_preference(&agent.name));
            ExtensibilityOutcome::Turn(Box::new(ResolvedExtensibilityTurn {
                prompt: agent.compose_prompt(task),
                model,
                notice: format!(
                    "Custom agent `{}` running.{}",
                    agent.name,
                    restriction_notice(&agent)
                ),
            }))
        }
        None => {
            app.push_display_message(DisplayMessage::error(format!(
                "Unknown custom agent '{name}'. Run /agent to list definitions from \
                 .alphacode/agents and ~/.alphacode/agents."
            )));
            ExtensibilityOutcome::Handled
        }
    }
}

fn resolve_custom_command(app: &mut App, trimmed: &str) -> ExtensibilityOutcome {
    let Some(rest) = trimmed.strip_prefix('/') else {
        return ExtensibilityOutcome::NotClaimed;
    };
    let (name, arguments) = match rest.split_once(char::is_whitespace) {
        Some((name, arguments)) => (name, arguments.trim()),
        None => (rest, ""),
    };
    if name.is_empty() || name.contains('/') {
        return ExtensibilityOutcome::NotClaimed;
    }
    let project = project_dir(app);
    let Some(command) = find_custom_command(project.as_deref(), name) else {
        return ExtensibilityOutcome::NotClaimed;
    };
    let rendered = command.render(arguments);
    let mut model = command.model.clone();
    let mut notice = format!("Custom command /{} running.", command.name);
    let prompt = match command.agent.as_deref() {
        Some(agent_name) => match find_custom_agent(project.as_deref(), agent_name) {
            Some(agent) => {
                if let Some(policy) = PendingDispatchPolicy::one_shot(&agent) {
                    stage_policy(app, policy);
                }
                if model.is_none() {
                    model = agent
                        .model
                        .clone()
                        .or_else(|| agent_model_preference(&agent.name));
                }
                notice.push_str(&restriction_notice(&agent));
                agent.compose_prompt(&rendered)
            }
            None => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Custom command /{} references unknown agent '{agent_name}' \
                     (looked in .alphacode/agents and ~/.alphacode/agents).",
                    command.name
                )));
                return ExtensibilityOutcome::Handled;
            }
        },
        None => rendered,
    };
    ExtensibilityOutcome::Turn(Box::new(ResolvedExtensibilityTurn {
        prompt,
        model,
        notice,
    }))
}

/// Stage a policy for transport. Local dispatch applies it
/// immediately; remote dispatch leaves it pending for the input path
/// to send to the daemon before the next turn.
fn stage_policy(app: &mut App, policy: PendingDispatchPolicy) {
    if app.is_remote {
        app.pending_dispatch_policy = Some(policy);
    } else {
        apply_policy_locally(app, &policy);
    }
}

fn apply_policy_locally(app: &App, policy: &PendingDispatchPolicy) {
    let session_id = app.session.id.clone();
    if policy.clear {
        crate::tool::set_session_permission_mode(&session_id, None);
    } else if policy.one_shot {
        crate::tool::set_session_one_shot_dispatch_policy(
            &session_id,
            policy
                .mode
                .as_deref()
                .and_then(|mode| PermissionMode::parse(mode).ok()),
            policy.allowed_tools.clone(),
        );
    } else {
        crate::tool::set_session_permission_mode(
            &session_id,
            policy
                .mode
                .as_deref()
                .and_then(|mode| PermissionMode::parse(mode).ok()),
        );
    }
}

/// Local-loop entry points for the shared dispatch table. The remote
/// input path intercepts these commands before they can be sent to
/// the daemon as literal prompt text and uses
/// [`resolve_extensibility_command`] directly.
pub(super) fn handle_mode_command(app: &mut App, trimmed: &str) -> bool {
    if slash_rest(trimmed, "/mode").is_none() && slash_rest(trimmed, "/permissions").is_none() {
        return false;
    }
    !matches!(
        resolve_extensibility_command(app, trimmed),
        ExtensibilityOutcome::NotClaimed
    )
}

pub(super) fn handle_agent_command(app: &mut App, trimmed: &str) -> bool {
    if slash_rest(trimmed, "/agent").is_none() {
        return false;
    }
    let outcome = resolve_extensibility_command(app, trimmed);
    run_local_outcome(app, outcome)
}

/// Custom slash commands from `.alphacode/commands` / `~/.alphacode/commands`.
/// Runs last in the dispatch table so built-ins always win name clashes.
pub(super) fn handle_custom_command(app: &mut App, trimmed: &str) -> bool {
    let outcome = resolve_extensibility_command(app, trimmed);
    run_local_outcome(app, outcome)
}

fn run_local_outcome(app: &mut App, outcome: ExtensibilityOutcome) -> bool {
    match outcome {
        ExtensibilityOutcome::NotClaimed => false,
        ExtensibilityOutcome::Handled => true,
        ExtensibilityOutcome::Turn(turn) => {
            if let Some(model) = turn.model.as_deref() {
                match crate::provider::set_model_with_auth_refresh(app.provider.as_ref(), model) {
                    Ok(()) => {
                        let active = app.finalize_model_switch(model);
                        app.set_status_notice(format!("Model → {active}"));
                    }
                    Err(error) => {
                        // Do not run the turn under the wrong model
                        // silently, and do not leave the one-shot
                        // restriction armed for an unrelated turn.
                        crate::tool::clear_session_one_shot_dispatch_policy(&app.session.id);
                        app.push_display_message(DisplayMessage::error(format!(
                            "Model switch to `{model}` failed, so the turn was not \
                             sent: {error}. Fix the model in the definition or switch \
                             with /model first."
                        )));
                        return true;
                    }
                }
            }
            app.set_status_notice(turn.notice.clone());
            super::commands::start_synthetic_user_turn(app, turn.prompt);
            true
        }
    }
}

/// Names+descriptions for palette/help listing.
pub(super) fn custom_command_entries(app: &App) -> Vec<(String, String)> {
    let project = project_dir(app);
    load_custom_commands(project.as_deref())
        .into_iter()
        .map(|command| (format!("/{}", command.name), command.description))
        .collect()
}
