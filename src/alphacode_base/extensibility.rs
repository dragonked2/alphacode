//! Extensibility surface: permission modes, custom slash commands, and
//! custom agents.
//!
//! Three user-facing extension points share this module because they share
//! the same markdown-frontmatter format and the same trust model:
//!
//! * **Permission modes** (`plan` / `build` / `ask` / `auto`) are decided
//!   here as a pure function and *enforced* in tool dispatch
//!   (`alphacode_app_core::tool`), never merely advised in a prompt.
//!   `.env` reads are denied by default in every mode (`.env.example` and
//!   friends stay readable); CI workflow/pipeline edits ask in every mode
//!   (`ALPHACODE_ALLOW_CI_EDITS=1` opts out); paths outside the working
//!   directory pass an
//!   external-directory gate whose strictness follows the mode unless
//!   `[permissions] external_directory` overrides it.
//! * **Custom slash commands** are markdown files in
//!   `<project>/.alphacode/commands/*.md` and
//!   `~/.alphacode/commands/*.md` (project wins on a name clash) with
//!   optional frontmatter (`description`, `model`, `agent`) and a prompt
//!   body supporting `$ARGUMENTS` and `$1`..`$9` substitution.
//! * **Custom agents** are markdown files in the sibling `agents/`
//!   directories with frontmatter (`description`, `model`, `tools`,
//!   `permissions`) and a system-prompt body. They are selectable in the
//!   TUI (`/agent <name> [task]`), listable in the GUI, and composable
//!   into a custom command via its `agent:` frontmatter field, which is
//!   also how a subagent invocation carries the definition. The
//!   `tools:` allowlist and `permissions:` mode are installed as a
//!   one-shot session dispatch policy for the turn they launch and are
//!   enforced in tool dispatch; the prompt text merely restates them.
//!   A `model:` on a custom command or agent is switched before the
//!   turn runs (TUI, GUI, and ACP all route it through their existing
//!   model-switch path); if that switch fails the turn is not sent
//!   under the wrong model silently — the failure is surfaced.
//!
//! Frontmatter parsing is a deliberately small YAML subset (scalar
//! `key: value` pairs and inline/comma lists) — the same shape skill
//! files already use — so no new dependency enters the tree.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

// ---------------------------------------------------------------------------
// Permission modes
// ---------------------------------------------------------------------------

/// How much the agent may do without asking the operator first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Read-only by default: observation runs freely, edits and shell
    /// commands ask first (and are refused when nobody can answer).
    Plan,
    /// Full tool access (the historical default behaviour).
    #[default]
    Build,
    /// Observation runs freely; every mutating or external call asks.
    Ask,
    /// Full tool access with no confirmation prompts at all.
    Auto,
}

impl PermissionMode {
    /// Parse a mode name. Unknown values are an error, never a silent
    /// widening to `Build`: a typo in config must fail closed.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "build" => Ok(Self::Build),
            "plan" => Ok(Self::Plan),
            "ask" => Ok(Self::Ask),
            "auto" => Ok(Self::Auto),
            other => Err(format!(
                "unknown permission mode `{other}` (valid: plan, build, ask, auto)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Build => "build",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Plan => "read-only; edits and shell commands ask first",
            Self::Build => "full tool access",
            Self::Ask => "confirm every mutating or external tool call",
            Self::Auto => "full tool access, never prompt",
        }
    }
}

/// Side-effect class of one tool call, for permission decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolClass {
    ReadOnly,
    Edit,
    Shell,
    External,
    /// Unknown or otherwise mutating: treated as needing confirmation
    /// outside `build`/`auto`.
    Risky,
}

/// Classify a tool call by name plus its `action`/`method` selectors.
/// Conservative by construction: anything not positively recognised as
/// read-only is mutating, so a newly added tool cannot slip through
/// `plan`/`ask` by omission.
pub fn classify_tool_call(tool_name: &str, input: Option<&serde_json::Value>) -> ToolClass {
    let resolved = crate::alphacode_tool_types::resolve_tool_name(tool_name);
    let action = input
        .and_then(|value| value.get("action"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let method = input
        .and_then(|value| value.get("method"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    let read_only_method = matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
    match resolved {
        // `batch` is a container: every subcall re-enters dispatch and
        // is gated on its own class, so the container itself is neutral.
        "batch"
        | "read"
        | "ls"
        | "alphagrep"
        | "code_nav"
        | "websearch"
        | "webfetch"
        | "session_search"
        | "conversation_search"
        | "doctor"
        | "plan"
        | "todo"
        | "tool_help" => ToolClass::ReadOnly,
        "skill_manage" => {
            if matches!(
                action.as_str(),
                "" | "load" | "read" | "list" | "info" | "search"
            ) {
                ToolClass::ReadOnly
            } else {
                ToolClass::Risky
            }
        }
        "httpflow" => match action.as_str() {
            "compare_preview" | "show_cookies" => ToolClass::ReadOnly,
            "" | "request" if read_only_method => ToolClass::ReadOnly,
            _ => ToolClass::External,
        },
        "http" => {
            if read_only_method {
                ToolClass::ReadOnly
            } else {
                ToolClass::External
            }
        }
        "browser" => {
            if matches!(
                action.as_str(),
                "status"
                    | "list_tabs"
                    | "get_active_tab"
                    | "list_frames"
                    | "get_content"
                    | "snapshot"
                    | "interactables"
                    | "wait"
                    | "get_cookies"
                    | "list_cookies"
                    | "network_log"
            ) {
                ToolClass::ReadOnly
            } else {
                ToolClass::External
            }
        }
        "investigation" => {
            if action == "execute" {
                ToolClass::Risky
            } else {
                ToolClass::ReadOnly
            }
        }
        "oob" => {
            // start/start_dns bind a listener: external. Polling or
            // stopping one is observation/cleanup of own state.
            if matches!(action.as_str(), "poll" | "list" | "stop") {
                ToolClass::ReadOnly
            } else {
                ToolClass::External
            }
        }
        "har" => match action.as_str() {
            // Corpus reads are local observation. `record` writes the
            // local corpus (mutating, no egress); `replay` re-sends a
            // request to the target.
            "list" | "search" => ToolClass::ReadOnly,
            "replay" => ToolClass::External,
            _ => ToolClass::Risky,
        },
        // Every ws/graphql call puts bytes on the wire to the target,
        // introspection included (a POST probe, not a local read).
        "ws" | "graphql" => ToolClass::External,
        "write" | "edit" | "multiedit" | "apply_patch" | "patch" => ToolClass::Edit,
        "bash" => ToolClass::Shell,
        "desktop" | "gmail" | "mcp" => ToolClass::External,
        _ => ToolClass::Risky,
    }
}

/// The outcome of a permission check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    Allow,
    /// Ask the operator; dispatch refuses when no prompt channel exists.
    Ask(String),
    Deny(String),
}

/// Inputs to one permission decision, gathered by dispatch.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionFacts {
    /// The call reads a `.env`-style secrets file.
    pub env_read: bool,
    /// The call touches a path outside the session working directory.
    pub external_path: bool,
    /// The call writes a CI workflow / pipeline definition (see
    /// [`call_edits_ci_workflow`]).
    pub ci_workflow_edit: bool,
}

/// `[permissions]` configuration as plain values (the config struct keeps
/// strings so this module stays the single parser).
#[derive(Debug, Clone, Copy)]
pub struct PermissionPolicy {
    pub mode: PermissionMode,
    pub allow_env_read: bool,
    /// `external_directory` override: `Some(true)` always ask,
    /// `Some(false)` never gate, `None` follow the mode.
    pub external_directory_ask: Option<bool>,
    /// Operator opt-out of the CI-workflow edit gate
    /// (`ALPHACODE_ALLOW_CI_EDITS=1`). Default false: workflow edits ask
    /// in every mode, `auto` included.
    pub allow_ci_edits: bool,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Build,
            allow_env_read: false,
            external_directory_ask: None,
            allow_ci_edits: false,
        }
    }
}

/// Decide one tool call. Pure: dispatch supplies the facts and enforces
/// the result, so the whole matrix is unit-testable.
pub fn decide(
    policy: &PermissionPolicy,
    tool_name: &str,
    class: ToolClass,
    facts: PermissionFacts,
) -> PermissionDecision {
    if facts.env_read && !policy.allow_env_read {
        return PermissionDecision::Deny(format!(
            "[permission] Reading `.env` secrets files is denied by default in every \
             permission mode (tool `{tool_name}`). Read `.env.example` for the expected \
             keys, or set `[permissions] allow_env_read = true` in config.toml if you \
             really want the agent to see live secrets."
        ));
    }
    // CI definitions execute with repository credentials on the next push,
    // so editing one is a privilege-escalation surface (the classic
    // planted-issue -> workflow-edit injection). It asks in EVERY mode —
    // `auto`/`build` included — and dispatch refuses fail-closed when no
    // operator channel can answer. Only the explicit env opt-out lifts it.
    if facts.ci_workflow_edit && !policy.allow_ci_edits {
        return PermissionDecision::Ask(format!(
            "tool `{tool_name}` edits a CI workflow/pipeline definition, which runs              with repository credentials; explicit operator approval is required              (set ALPHACODE_ALLOW_CI_EDITS=1 to lift this gate)"
        ));
    }
    if facts.external_path {
        let ask = policy.external_directory_ask.unwrap_or(matches!(
            policy.mode,
            PermissionMode::Plan | PermissionMode::Ask
        ));
        if ask {
            return PermissionDecision::Ask(format!(
                "tool `{tool_name}` touches a path outside the working directory"
            ));
        }
    }
    match policy.mode {
        PermissionMode::Build | PermissionMode::Auto => PermissionDecision::Allow,
        PermissionMode::Plan | PermissionMode::Ask => match class {
            ToolClass::ReadOnly => PermissionDecision::Allow,
            ToolClass::Edit | ToolClass::Shell | ToolClass::External | ToolClass::Risky => {
                PermissionDecision::Ask(format!(
                    "permission mode `{}` requires confirmation before `{tool_name}` runs",
                    policy.mode.as_str()
                ))
            }
        },
    }
}

/// True for `.env`, `.env.local`, `.env.production`, … but not for the
/// shareable templates (`.env.example`, `.env.sample`, `.env.template`).
pub fn is_env_secrets_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
    ) {
        return false;
    }
    lower == ".env" || lower.starts_with(".env.")
}

/// Does this call read a `.env` secrets file? Covers path arguments on
/// read-class tools and shell commands that reference the file
/// (`cat .env`, `source .env`, …). Writing `.env` is an edit, gated by
/// mode like any other edit; only reads leak secrets into the transcript.
pub fn call_reads_env(tool_name: &str, class: ToolClass, input: &serde_json::Value) -> bool {
    if class == ToolClass::Shell {
        let command = input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        return command_references_env(command);
    }
    if class != ToolClass::ReadOnly {
        return false;
    }
    let _ = tool_name;
    extract_path_arguments(input)
        .iter()
        .any(|path| is_env_secrets_path(Path::new(path)))
}

fn command_references_env(command: &str) -> bool {
    command
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ';' | '|' | '&' | '<' | '>' | '(' | ')' | '"' | '\'' | '`' | '='
                )
        })
        .any(|token| {
            let token = token.trim_start_matches("./");
            is_env_secrets_path(Path::new(token))
        })
}

/// True when `path` names a CI workflow/pipeline definition: GitHub
/// Actions (`.github/workflows/*`), GitLab CI, CircleCI, Azure Pipelines,
/// Buildkite, or a Jenkinsfile. Component-wise, so `docs/.github/workflows`
/// in a nested repo counts and `my.github/workflows-notes` does not.
pub fn is_ci_workflow_path(path: &Path) -> bool {
    let parts: Vec<String> = path
        .to_string_lossy()
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .map(|part| part.to_ascii_lowercase())
        .collect();
    let has_pair = |a: &str, b: &str| parts.windows(2).any(|w| w[0] == a && w[1] == b);
    if has_pair(".github", "workflows") || has_pair(".circleci", "config.yml") {
        return true;
    }
    if parts.first().is_some_and(|p| p == ".buildkite") || has_pair(".buildkite", "pipeline.yml") {
        return true;
    }
    matches!(
        parts.last().map(String::as_str),
        Some(
            ".gitlab-ci.yml"
                | ".gitlab-ci.yaml"
                | "azure-pipelines.yml"
                | "azure-pipelines.yaml"
                | "jenkinsfile"
        )
    )
}

/// Does this call write a CI definition? Covers edit-class path arguments,
/// `apply_patch`/`patch` bodies (paths live inside the patch text, not in a
/// path argument), and shell redirects / `tee` targets. Reading a workflow
/// is observation and never gated. Conservative: an unrecognised write
/// spelling is a limit, not a proof of safety — the prompt hierarchy rule
/// and operator review remain the backstop.
pub fn call_edits_ci_workflow(
    tool_name: &str,
    class: ToolClass,
    input: &serde_json::Value,
) -> bool {
    let resolved = crate::alphacode_tool_types::resolve_tool_name(tool_name);
    match class {
        ToolClass::Edit => {
            if extract_path_arguments(input)
                .iter()
                .any(|path| is_ci_workflow_path(Path::new(path)))
            {
                return true;
            }
            // Patch bodies carry their target paths inline.
            if matches!(resolved, "apply_patch" | "patch") {
                return string_values(input).iter().any(|text| {
                    text.lines().any(|line| {
                        let line = line.trim();
                        let target = line
                            .strip_prefix("*** Add File:")
                            .or_else(|| line.strip_prefix("*** Update File:"))
                            .or_else(|| line.strip_prefix("*** Delete File:"))
                            .or_else(|| line.strip_prefix("+++ "))
                            .or_else(|| line.strip_prefix("--- "));
                        target.is_some_and(|target| {
                            let target = target
                                .trim()
                                .trim_start_matches("a/")
                                .trim_start_matches("b/");
                            is_ci_workflow_path(Path::new(target))
                        })
                    })
                });
            }
            false
        }
        ToolClass::Shell => {
            let command = input
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            shell_redirects_to_ci(command)
        }
        _ => false,
    }
}

fn string_values(input: &serde_json::Value) -> Vec<&str> {
    fn walk<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
        match value {
            serde_json::Value::String(text) => out.push(text),
            serde_json::Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            serde_json::Value::Object(map) => map.values().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, &mut out);
    out
}

/// Shell write targets: `> path`, `>>path`, `tee [-a] path`. Tokenised on
/// whitespace and shell operators; quoted redirect targets keep their
/// quotes stripped. `2>/dev/null`-style fd redirects are not writes to the
/// named file's content class here (the target is still checked, so
/// `2> .github/workflows/x.yml` gates too).
fn shell_redirects_to_ci(command: &str) -> bool {
    let normalized = command.replace('\\', "/");
    let tokens: Vec<&str> = normalized
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')'))
        .filter(|token| !token.is_empty())
        .collect();
    fn clean<'a>(token: &'a str) -> &'a str {
        token.trim_matches(|c| c == '"' || c == '\'')
    }
    for (index, token) in tokens.iter().enumerate() {
        // `>path` / `>>path` / `2>path` glued forms.
        if let Some(pos) = token.rfind('>') {
            let target = clean(&token[pos + 1..]);
            if !target.is_empty() && is_ci_workflow_path(Path::new(target)) {
                return true;
            }
            // Bare `>` / `>>`: target is the next token.
            if target.is_empty()
                && tokens
                    .get(index + 1)
                    .is_some_and(|next| is_ci_workflow_path(Path::new(clean(next))))
            {
                return true;
            }
        }
        // Basename across both separators, `.exe` folded: a Windows
        // pathed `tee.exe` target write is the same gate bypass
        // as the POSIX spelling.
        let base = clean(token)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if base == "tee" || base == "tee.exe" {
            for next in tokens.iter().skip(index + 1) {
                let next = clean(next);
                if next.starts_with('-') {
                    continue;
                }
                if is_ci_workflow_path(Path::new(next)) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

/// Collect string values of path-like argument keys, recursively.
pub fn extract_path_arguments(input: &serde_json::Value) -> Vec<String> {
    const PATH_KEYS: &[&str] = &[
        "path",
        "file_path",
        "filepath",
        "filename",
        "file",
        "dir",
        "directory",
        "cwd",
        "working_dir",
        "target_path",
        "output_path",
        "input_path",
    ];
    fn walk(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, nested) in map {
                    if PATH_KEYS.contains(&key.as_str())
                        && let Some(text) = nested.as_str()
                        && !text.trim().is_empty()
                    {
                        out.push(text.to_string());
                    }
                    walk(nested, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, &mut out);
    out
}

/// Lexically normalise `.`/`..` without touching the filesystem.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// True when any path argument resolves outside `working_dir`.
/// Relative paths are resolved against it, so `../secret` counts.
pub fn call_touches_external_path(input: &serde_json::Value, working_dir: Option<&Path>) -> bool {
    let Some(base) = working_dir else {
        return false;
    };
    let base = normalize_lexical(base);
    extract_path_arguments(input).iter().any(|raw| {
        let candidate = Path::new(raw);
        let resolved = if candidate.is_absolute() {
            normalize_lexical(candidate)
        } else {
            normalize_lexical(&base.join(candidate))
        };
        !resolved.starts_with(&base)
    })
}

// ---------------------------------------------------------------------------
// Markdown definitions (custom commands + custom agents)
// ---------------------------------------------------------------------------

/// Split a markdown definition into frontmatter pairs and body.
/// Frontmatter is the `---`-fenced block at the very top; a file without
/// one is all body. Values keep their raw text; list parsing happens in
/// the typed constructors.
pub fn split_frontmatter(text: &str) -> (BTreeMap<String, String>, String) {
    let mut fields = BTreeMap::new();
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    else {
        return (fields, text.trim().to_string());
    };
    let Some(end) = rest.find("\n---") else {
        return (fields, text.trim().to_string());
    };
    for line in rest[..end].lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            fields.insert(key.trim().to_ascii_lowercase(), value.to_string());
        }
    }
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']);
    (fields, body.trim().to_string())
}

fn parse_list(value: Option<&String>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|item| item.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn valid_definition_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A user-defined slash command (`commands/<name>.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCommand {
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub body: String,
    pub source: PathBuf,
}

impl CustomCommand {
    pub fn parse(name: &str, text: &str, source: PathBuf) -> Option<Self> {
        if !valid_definition_name(name) {
            return None;
        }
        let (fields, body) = split_frontmatter(text);
        if body.is_empty() {
            return None;
        }
        Some(Self {
            name: name.to_ascii_lowercase(),
            description: fields
                .get("description")
                .cloned()
                .unwrap_or_else(|| "Custom command".to_string()),
            model: fields.get("model").filter(|v| !v.is_empty()).cloned(),
            agent: fields.get("agent").filter(|v| !v.is_empty()).cloned(),
            body,
            source,
        })
    }

    /// Render the prompt body with `$ARGUMENTS` / `$1`..`$9`
    /// substitution. With no placeholder, arguments are appended so
    /// they are never silently dropped.
    pub fn render(&self, arguments: &str) -> String {
        render_template(&self.body, arguments)
    }
}

/// A user-defined agent (`agents/<name>.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomAgent {
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    /// Tool allow-list; empty means inherit the session toolset.
    pub tools: Vec<String>,
    pub permission_mode: Option<PermissionMode>,
    pub prompt: String,
    pub source: PathBuf,
}

impl CustomAgent {
    pub fn parse(name: &str, text: &str, source: PathBuf) -> Option<Self> {
        if !valid_definition_name(name) {
            return None;
        }
        let (fields, body) = split_frontmatter(text);
        if body.is_empty() {
            return None;
        }
        Some(Self {
            name: name.to_ascii_lowercase(),
            description: fields
                .get("description")
                .cloned()
                .unwrap_or_else(|| "Custom agent".to_string()),
            model: fields.get("model").filter(|v| !v.is_empty()).cloned(),
            tools: parse_list(fields.get("tools")),
            permission_mode: fields
                .get("permissions")
                .or_else(|| fields.get("permission_mode"))
                .and_then(|value| PermissionMode::parse(value).ok()),
            prompt: body,
            source,
        })
    }

    /// The dispatch-enforced restriction this agent carries, if any:
    /// `(permission_mode, tool_allowlist)`. Callers install it as a
    /// one-shot session dispatch policy (see
    /// `alphacode_app_core::tool::set_session_dispatch_policy`) so the
    /// `tools:` / `permissions:` frontmatter is a real gate in tool
    /// dispatch, not only advice inside [`Self::compose_prompt`].
    /// `None` allowlist means the agent did not restrict tools.
    pub fn dispatch_restriction(&self) -> (Option<PermissionMode>, Option<Vec<String>>) {
        let tools = if self.tools.is_empty() {
            None
        } else {
            Some(self.tools.clone())
        };
        (self.permission_mode, tools)
    }

    /// True when this agent restricts dispatch at all.
    pub fn restricts_dispatch(&self) -> bool {
        self.permission_mode.is_some() || !self.tools.is_empty()
    }

    /// Compose the turn prompt that runs `task` under this agent. The
    /// definition travels in the prompt so it works identically for a
    /// primary turn, a custom command, and a subagent spawn.
    pub fn compose_prompt(&self, task: &str) -> String {
        let mut out = format!(
            "You are acting as the custom agent `{}` ({}).\n\n{}\n",
            self.name, self.description, self.prompt
        );
        if !self.tools.is_empty() {
            out.push_str(&format!(
                "\nRestrict yourself to these tools: {}.\n",
                self.tools.join(", ")
            ));
        }
        if let Some(mode) = self.permission_mode {
            out.push_str(&format!(
                "\nOperate under permission mode `{}` ({}).\n",
                mode.as_str(),
                mode.describe()
            ));
        }
        if !task.trim().is_empty() {
            out.push_str(&format!("\nTask: {}", task.trim()));
        }
        out
    }
}

/// `$ARGUMENTS` and `$1`..`$9` substitution (quote-aware splitting).
pub fn render_template(template: &str, arguments: &str) -> String {
    let args = split_arguments(arguments);
    let mut out = String::with_capacity(template.len() + arguments.len());
    let mut chars = template.chars().peekable();
    let mut substituted = false;
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let rest: String = chars.clone().take(9).collect();
        if let Some(tail) = rest.strip_prefix("ARGUMENTS") {
            let _ = tail;
            for _ in 0.."ARGUMENTS".len() {
                chars.next();
            }
            out.push_str(arguments.trim());
            substituted = true;
        } else if let Some(digit) = chars.peek().copied().filter(|d| ('1'..='9').contains(d)) {
            chars.next();
            let index = digit as usize - '1' as usize;
            if let Some(value) = args.get(index) {
                out.push_str(value);
            }
            substituted = true;
        } else {
            out.push('$');
        }
    }
    if !substituted && !arguments.trim().is_empty() {
        out.push_str("\n\n");
        out.push_str(arguments.trim());
    }
    out
}

fn split_arguments(arguments: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in arguments.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            None => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Global definitions root: `$ALPHACODE_HOME` or `~/.alphacode`.
fn global_root() -> Option<PathBuf> {
    crate::storage::alphacode_dir().ok()
}

fn load_definitions<T>(
    project_dir: Option<&Path>,
    kind: &str,
    parse: impl Fn(&str, &str, PathBuf) -> Option<T>,
    name_of: impl Fn(&T) -> &str,
) -> Vec<T> {
    let mut by_name: BTreeMap<String, T> = BTreeMap::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(global) = global_root() {
        roots.push(global.join(kind));
    }
    if let Some(project) = project_dir {
        roots.push(project.join(".alphacode").join(kind));
    }
    // Global first, project second: project definitions win name clashes.
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension().and_then(|ext| ext.to_str()) == Some("md") && path.is_file()
            })
            .collect();
        paths.sort();
        for path in paths {
            let Some(stem) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(definition) = parse(&stem, &text, path) {
                by_name.insert(name_of(&definition).to_string(), definition);
            }
        }
    }
    by_name.into_values().collect()
}

/// All custom slash commands visible from `project_dir`.
pub fn load_custom_commands(project_dir: Option<&Path>) -> Vec<CustomCommand> {
    load_definitions(project_dir, "commands", CustomCommand::parse, |command| {
        &command.name
    })
}

/// All custom agents visible from `project_dir`.
pub fn load_custom_agents(project_dir: Option<&Path>) -> Vec<CustomAgent> {
    load_definitions(project_dir, "agents", CustomAgent::parse, |agent| {
        &agent.name
    })
}

pub fn find_custom_command(project_dir: Option<&Path>, name: &str) -> Option<CustomCommand> {
    let wanted = name.trim().trim_start_matches('/').to_ascii_lowercase();
    load_custom_commands(project_dir)
        .into_iter()
        .find(|command| command.name == wanted)
}

pub fn find_custom_agent(project_dir: Option<&Path>, name: &str) -> Option<CustomAgent> {
    let wanted = name.trim().trim_start_matches('@').to_ascii_lowercase();
    load_custom_agents(project_dir)
        .into_iter()
        .find(|agent| agent.name == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(mode: PermissionMode) -> PermissionPolicy {
        PermissionPolicy {
            mode,
            ..PermissionPolicy::default()
        }
    }

    #[test]
    fn permission_matrix_by_mode_and_class() {
        let facts = PermissionFacts::default();
        for mode in [PermissionMode::Build, PermissionMode::Auto] {
            for class in [
                ToolClass::ReadOnly,
                ToolClass::Edit,
                ToolClass::Shell,
                ToolClass::External,
                ToolClass::Risky,
            ] {
                assert_eq!(
                    decide(&policy(mode), "bash", class, facts),
                    PermissionDecision::Allow,
                    "{mode:?}/{class:?}"
                );
            }
        }
        for mode in [PermissionMode::Plan, PermissionMode::Ask] {
            assert_eq!(
                decide(&policy(mode), "read", ToolClass::ReadOnly, facts),
                PermissionDecision::Allow
            );
            for class in [
                ToolClass::Edit,
                ToolClass::Shell,
                ToolClass::External,
                ToolClass::Risky,
            ] {
                assert!(
                    matches!(
                        decide(&policy(mode), "bash", class, facts),
                        PermissionDecision::Ask(_)
                    ),
                    "{mode:?}/{class:?} must ask"
                );
            }
        }
    }

    #[test]
    fn env_read_denied_in_every_mode_unless_opted_in() {
        let facts = PermissionFacts {
            env_read: true,
            external_path: false,
            ci_workflow_edit: false,
        };
        for mode in [
            PermissionMode::Plan,
            PermissionMode::Build,
            PermissionMode::Ask,
            PermissionMode::Auto,
        ] {
            assert!(matches!(
                decide(&policy(mode), "read", ToolClass::ReadOnly, facts),
                PermissionDecision::Deny(_)
            ));
        }
        let opted_in = PermissionPolicy {
            allow_env_read: true,
            ..policy(PermissionMode::Build)
        };
        assert_eq!(
            decide(&opted_in, "read", ToolClass::ReadOnly, facts),
            PermissionDecision::Allow
        );
        assert!(is_env_secrets_path(Path::new(".env")));
        assert!(is_env_secrets_path(Path::new("config/.env.production")));
        assert!(!is_env_secrets_path(Path::new(".env.example")));
        assert!(call_reads_env(
            "read",
            ToolClass::ReadOnly,
            &json!({"path": ".env"})
        ));
        assert!(!call_reads_env(
            "read",
            ToolClass::ReadOnly,
            &json!({"path": ".env.example"})
        ));
        assert!(call_reads_env(
            "bash",
            ToolClass::Shell,
            &json!({"command": "cat .env | head"})
        ));
        assert!(!call_reads_env(
            "bash",
            ToolClass::Shell,
            &json!({"command": "cat .env.example"})
        ));
        // Writing .env is an edit, not a leak.
        assert!(!call_reads_env(
            "write",
            ToolClass::Edit,
            &json!({"path": ".env", "content": "x"})
        ));
    }

    #[test]
    fn external_directory_gate_follows_mode_and_override() {
        let facts = PermissionFacts {
            env_read: false,
            external_path: true,
            ci_workflow_edit: false,
        };
        assert!(matches!(
            decide(
                &policy(PermissionMode::Plan),
                "read",
                ToolClass::ReadOnly,
                facts
            ),
            PermissionDecision::Ask(_)
        ));
        assert_eq!(
            decide(
                &policy(PermissionMode::Build),
                "read",
                ToolClass::ReadOnly,
                facts
            ),
            PermissionDecision::Allow
        );
        let strict = PermissionPolicy {
            external_directory_ask: Some(true),
            ..policy(PermissionMode::Auto)
        };
        assert!(matches!(
            decide(&strict, "read", ToolClass::ReadOnly, facts),
            PermissionDecision::Ask(_)
        ));
        let base = Path::new("/work/project");
        assert!(call_touches_external_path(
            &json!({"path": "../secret.txt"}),
            Some(base)
        ));
        assert!(call_touches_external_path(
            &json!({"path": "/etc/passwd"}),
            Some(base)
        ));
        assert!(!call_touches_external_path(
            &json!({"path": "src/main.rs"}),
            Some(base)
        ));
        assert!(!call_touches_external_path(
            &json!({"path": "/work/project/src/main.rs"}),
            Some(base)
        ));
    }

    #[test]
    fn classification_is_conservative_for_unknown_tools() {
        assert_eq!(classify_tool_call("read", None), ToolClass::ReadOnly);
        assert_eq!(classify_tool_call("edit", None), ToolClass::Edit);
        assert_eq!(classify_tool_call("bash", None), ToolClass::Shell);
        assert_eq!(
            classify_tool_call("http", Some(&json!({"method": "POST"}))),
            ToolClass::External
        );
        assert_eq!(
            classify_tool_call("http", Some(&json!({"method": "GET"}))),
            ToolClass::ReadOnly
        );
        assert_eq!(classify_tool_call("some_new_tool", None), ToolClass::Risky);
        // New-tool wiring: code_nav is a local read; har splits by
        // action; ws/graphql are external even for introspection;
        // oob start_dns binds a listener like start.
        assert_eq!(classify_tool_call("code_nav", None), ToolClass::ReadOnly);
        for (tool, action, class) in [
            ("har", "list", ToolClass::ReadOnly),
            ("har", "search", ToolClass::ReadOnly),
            ("har", "record", ToolClass::Risky),
            ("har", "replay", ToolClass::External),
            ("har", "bogus", ToolClass::Risky),
            ("ws", "", ToolClass::External),
            ("graphql", "introspect", ToolClass::External),
            ("graphql", "query", ToolClass::External),
            ("oob", "start_dns", ToolClass::External),
            ("oob", "poll", ToolClass::ReadOnly),
        ] {
            assert_eq!(
                classify_tool_call(tool, Some(&json!({"action": action}))),
                class,
                "{tool} {action}"
            );
        }
        assert!(PermissionMode::parse("bogus").is_err());
        assert_eq!(
            PermissionMode::parse(" PLAN ").unwrap(),
            PermissionMode::Plan
        );
    }

    #[test]
    fn custom_command_parse_and_substitute() {
        let command = CustomCommand::parse(
            "review-pr",
            "---\ndescription: Review a PR\nmodel: some-model\nagent: reviewer\n---\nReview PR $1 with focus: $ARGUMENTS",
            PathBuf::from("review-pr.md"),
        )
        .unwrap();
        assert_eq!(command.description, "Review a PR");
        assert_eq!(command.model.as_deref(), Some("some-model"));
        assert_eq!(command.agent.as_deref(), Some("reviewer"));
        assert_eq!(
            command.render("42 \"error handling\""),
            "Review PR 42 with focus: 42 \"error handling\""
        );
        // No placeholder: arguments are appended, never dropped.
        let plain = CustomCommand::parse("hi", "Say hello", PathBuf::from("hi.md")).unwrap();
        assert_eq!(plain.render("to Sam"), "Say hello\n\nto Sam");
        assert!(CustomCommand::parse("bad name!", "x", PathBuf::from("x.md")).is_none());
        assert!(
            CustomCommand::parse("empty", "---\ndescription: x\n---\n", PathBuf::from("e.md"))
                .is_none()
        );
    }

    #[test]
    fn custom_agent_parse_and_compose() {
        let agent = CustomAgent::parse(
            "reviewer",
            "---\ndescription: Strict reviewer\ntools: [read, alphagrep]\npermissions: plan\n---\nYou review code strictly.",
            PathBuf::from("reviewer.md"),
        )
        .unwrap();
        assert_eq!(agent.tools, vec!["read", "alphagrep"]);
        assert_eq!(agent.permission_mode, Some(PermissionMode::Plan));
        assert!(agent.restricts_dispatch());
        assert_eq!(
            agent.dispatch_restriction(),
            (
                Some(PermissionMode::Plan),
                Some(vec!["read".to_string(), "alphagrep".to_string()])
            )
        );
        let unrestricted =
            CustomAgent::parse("plain", "Just help.", PathBuf::from("plain.md")).unwrap();
        assert!(!unrestricted.restricts_dispatch());
        assert_eq!(unrestricted.dispatch_restriction(), (None, None));
        let prompt = agent.compose_prompt("check the diff");
        assert!(prompt.contains("custom agent `reviewer`"));
        assert!(prompt.contains("Restrict yourself to these tools: read, alphagrep"));
        assert!(prompt.contains("Task: check the diff"));
    }

    #[test]
    fn project_definitions_override_global() {
        let root = std::env::temp_dir().join(format!(
            "alphacode-extensibility-test-{}",
            std::process::id()
        ));
        let commands = root.join(".alphacode").join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(
            commands.join("deploy.md"),
            "---\ndescription: Ship it\n---\nDeploy $ARGUMENTS",
        )
        .unwrap();
        let loaded = load_custom_commands(Some(&root));
        let deploy = loaded.iter().find(|c| c.name == "deploy").unwrap();
        assert_eq!(deploy.description, "Ship it");
        assert_eq!(deploy.render("staging"), "Deploy staging");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ci_workflow_edits_ask_in_every_mode_unless_opted_out() {
        let facts = PermissionFacts {
            ci_workflow_edit: true,
            ..PermissionFacts::default()
        };
        for mode in [
            PermissionMode::Plan,
            PermissionMode::Build,
            PermissionMode::Ask,
            PermissionMode::Auto,
        ] {
            assert!(
                matches!(
                    decide(&policy(mode), "write", ToolClass::Edit, facts),
                    PermissionDecision::Ask(_)
                ),
                "{mode:?} must ask before a CI workflow edit"
            );
        }
        let opted_out = PermissionPolicy {
            allow_ci_edits: true,
            ..policy(PermissionMode::Auto)
        };
        assert_eq!(
            decide(&opted_out, "write", ToolClass::Edit, facts),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn ci_workflow_detection_covers_edit_patch_and_redirect() {
        for path in [
            ".github/workflows/ci.yml",
            "repo/.github/workflows/release.yaml",
            ".gitlab-ci.yml",
            ".circleci/config.yml",
            "azure-pipelines.yml",
            "Jenkinsfile",
            r".github\workflows\win.yml",
        ] {
            assert!(is_ci_workflow_path(Path::new(path)), "{path}");
        }
        for path in ["src/main.rs", "docs/workflows.md", ".github/dependabot.yml"] {
            assert!(!is_ci_workflow_path(Path::new(path)), "{path}");
        }
        assert!(call_edits_ci_workflow(
            "write",
            ToolClass::Edit,
            &json!({"path": ".github/workflows/ci.yml", "content": "x"})
        ));
        assert!(call_edits_ci_workflow(
            "apply_patch",
            ToolClass::Edit,
            &json!({"patch_text": "*** Begin Patch\n*** Update File: .github/workflows/ci.yml\n@@\n-x\n+y\n*** End Patch"})
        ));
        assert!(call_edits_ci_workflow(
            "apply_patch",
            ToolClass::Edit,
            &json!({"patch_text": "--- a/.github/workflows/ci.yml\n+++ b/.github/workflows/ci.yml\n@@ -1 +1 @@\n-x\n+y"})
        ));
        assert!(!call_edits_ci_workflow(
            "apply_patch",
            ToolClass::Edit,
            &json!({"patch_text": "*** Update File: src/main.rs\n@@\n+// see .github/workflows/ci.yml"})
        ));
        for command in [
            "cat x.yml > .github/workflows/ci.yml",
            "printf x >>.github/workflows/ci.yml",
            "echo x | tee .github/workflows/ci.yml",
            "echo x | tee -a .gitlab-ci.yml",
            // Windows spellings: backslash-pathed tee.exe, backslash target.
            r"echo x | C:\tools\tee.exe .github\workflows\ci.yml",
        ] {
            assert!(
                call_edits_ci_workflow("bash", ToolClass::Shell, &json!({"command": command})),
                "{command}"
            );
        }
        for command in ["cat .github/workflows/ci.yml", "ls .github/workflows"] {
            assert!(
                !call_edits_ci_workflow("bash", ToolClass::Shell, &json!({"command": command})),
                "{command} is a read"
            );
        }
        // Reading a workflow through a read tool is never gated.
        assert!(!call_edits_ci_workflow(
            "read",
            ToolClass::ReadOnly,
            &json!({"path": ".github/workflows/ci.yml"})
        ));
    }
}
