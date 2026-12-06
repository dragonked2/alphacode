use crate::alphacode_agent_runtime::InterruptSignal;
use crate::alphacode_message_types::ToolDefinition;
use crate::alphacode_tool_types::ToolOutput;
use anyhow::Result;
use async_trait::async_trait;
use dirs;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Normalize a path string that may be in MSYS/POSIX form (`/c/Users/...`,
/// `/C/Users/...`, `//c/Users/...`) to a Windows path (`C:\Users\...`).
/// Also handles `~` and `~/` via `dirs::home_dir()`.
/// Returns the original string if no normalization applies.
pub fn normalize_host_path(input: &str) -> String {
    let trimmed = input.trim();
    // Handle ~ and ~/ at start
    if trimmed == "~" {
        return dirs::home_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| trimmed.to_string());
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return dirs::home_dir()
            .map(|p| p.join(rest).to_string_lossy().to_string())
            .unwrap_or_else(|| trimmed.to_string());
    }

    // Detect MSYS/POSIX absolute paths like /c/Users/... or //c/Users/...
    // They start with / followed by a single letter then / or \
    // Check first char is /
    let mut chars = trimmed.chars();
    if chars.next() != Some('/') {
        return trimmed.to_string();
    }

    // Check second char - could be drive letter (single-slash) or / (double-slash)
    let second = chars.next();
    let third = chars.next();

    // Case 1: single-slash form /c/Users/...
    // second = drive letter, third = separator
    if let (Some(drive_letter), Some(sep)) = (second, third)
        && drive_letter.is_ascii_alphabetic()
        && (sep == '/' || sep == '\\')
    {
        // Reconstruct: drive_letter + rest of chars
        let rest: String = std::iter::once(drive_letter).chain(chars).collect();
        let rest = rest.trim_start_matches(['/', '\\']);
        let drive = drive_letter.to_ascii_uppercase();
        return format!("{drive}:\\{rest}").replace('/', "\\");
    }

    // Case 2: double-slash form //c/Users/...
    // second = '/', third = drive letter
    if second == Some('/') {
        let drive_letter = third;
        let fourth = chars.next(); // the separator after drive letter
        if let (Some(drive_letter), Some(sep)) = (drive_letter, fourth)
            && drive_letter.is_ascii_alphabetic()
            && (sep == '/' || sep == '\\')
        {
            let rest: String = std::iter::once(drive_letter).chain(chars).collect();
            let rest = rest.trim_start_matches(['/', '\\']);
            let drive = drive_letter.to_ascii_uppercase();
            return format!("{drive}:\\{rest}").replace('/', "\\");
        }
    }

    trimmed.to_string()
}

pub const TOOL_INTENT_DESCRIPTION: &str =
    "Optional short label shown in the UI: why this call is being made.";

pub fn intent_schema_property() -> Value {
    serde_json::json!({
        "type": "string",
        "description": TOOL_INTENT_DESCRIPTION,
    })
}

/// Ensure a tool parameter schema declares the shared `intent` property.
/// The property is optional (not added to `required`) because every tool
/// deserializes it as `Option<String>` with `#[serde(default)]`. Marking it
/// required in the schema confuses models into sending malformed calls
/// (e.g. empty objects or missing required fields like `command`/`file_path`).
pub fn ensure_intent_in_schema(mut schema: Value) -> Value {
    let Some(object) = schema.as_object_mut() else {
        return schema;
    };
    // Only touch object-shaped parameter schemas.
    let is_object_schema = object
        .get("type")
        .and_then(|t| t.as_str())
        .map(|t| t == "object")
        .unwrap_or_else(|| object.contains_key("properties"));
    if !is_object_schema {
        return schema;
    }

    let properties = object
        .entry("properties")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if let Some(properties) = properties.as_object_mut() {
        properties
            .entry("intent")
            .or_insert_with(intent_schema_property);
    }

    schema
}

/// A request for stdin input from a running command.
pub struct StdinInputRequest {
    pub request_id: String,
    pub prompt: String,
    pub is_password: bool,
    pub response_tx: tokio::sync::oneshot::Sender<String>,
}

#[derive(Clone)]
pub struct ToolContext {
    pub session_id: String,
    pub message_id: String,
    pub tool_call_id: String,
    pub working_dir: Option<PathBuf>,
    pub stdin_request_tx: Option<tokio::sync::mpsc::UnboundedSender<StdinInputRequest>>,
    pub graceful_shutdown_signal: Option<InterruptSignal>,
    pub execution_mode: ToolExecutionMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionMode {
    AgentTurn,
    Direct,
}

/// Scheduler-visible side-effect class for a tool.
///
/// The default is deliberately conservative. Tools only opt into
/// [`ReadOnly`](Self::ReadOnly) after verifying that concurrent calls do not
/// mutate shared state or produce external side effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionClass {
    /// Safe to run concurrently when the scheduler has an available slot.
    ReadOnly,
    /// Changes local state; mutating calls remain ordered by default.
    Mutating,
    /// Requires exclusive access to a session-scoped resource.
    Exclusive,
    /// Starts work and returns a job handle.
    Background,
    /// Changes a remote system or otherwise consumes an external side effect.
    ExternalEffect,
}

impl ToolContext {
    pub fn for_subcall(&self, tool_call_id: String) -> Self {
        Self {
            session_id: self.session_id.clone(),
            message_id: self.message_id.clone(),
            tool_call_id,
            working_dir: self.working_dir.clone(),
            stdin_request_tx: self.stdin_request_tx.clone(),
            graceful_shutdown_signal: self.graceful_shutdown_signal.clone(),
            execution_mode: self.execution_mode,
        }
    }

    pub fn resolve_path(&self, path: &Path) -> PathBuf {
        // Normalize MSYS/POSIX paths first
        let path_str = normalize_host_path(&path.to_string_lossy());
        let path = Path::new(&path_str);
        if path.is_absolute() {
            path.to_path_buf()
        } else if let Some(ref base) = self.working_dir {
            base.join(path)
        } else {
            path.to_path_buf()
        }
    }

    /// Resolve host filesystem paths for read-only access. Destructive-target
    /// policy belongs to writes: it must not prevent listing a drive or home.
    pub fn resolve_path_for_read(&self, path: &Path) -> PathBuf {
        // Normalize MSYS/POSIX paths first
        let path_str = normalize_host_path(&path.to_string_lossy());
        let path = Path::new(&path_str);
        let joined = self.resolve_path(path);

        // Resolve the deepest existing ancestor so a symlinked parent is
        // followed, then re-attach the segments that do not exist yet.
        let mut existing: &Path = joined.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            match (existing.file_name(), existing.parent()) {
                (Some(name), Some(parent)) => {
                    tail.push(name.to_os_string());
                    existing = parent;
                }
                // Reached the filesystem root without finding anything that
                // exists; use what we have.
                _ => break,
            }
        }
        let real = existing
            .canonicalize()
            .unwrap_or_else(|_| existing.to_path_buf());
        let mut resolved = real;
        for segment in tail.into_iter().rev() {
            resolved.push(segment);
        }

        resolved
    }

    /// Resolve `path` and reject destructive access to protected locations.
    ///
    /// [`Self::resolve_path`] is a *purely lexical* join: it does not collapse
    /// `..`, does not resolve symlinks, and does not check containment. Handing
    /// its output straight to `fs::write` meant
    /// `write("..\\..\\..\\..\\.ssh\\authorized_keys")` reached
    /// `C:\Users\<user>\.ssh\authorized_keys`. Only the two patch tools consulted
    /// `is_catastrophic_target`; `write` / `edit` / `multiedit` / `read` / `ls`
    /// had no path check at all, and the sole mitigation was prose in the tool
    /// description asking the model to behave.
    ///
    /// The check here is mechanical, and there are two independent parts
    /// because either alone is insufficient:
    ///
    /// 1. **Catastrophic targets are refused outright** — the same policy the
    ///    patch tools already apply, now applied consistently.
    /// 2. **Symlinks are resolved before the check.** Canonicalizing only the
    ///    deepest *existing* ancestor and re-appending the not-yet-created tail
    ///    means a symlink inside the working directory that points at
    ///    `~/.ssh` or `C:\Windows` is caught; a purely lexical check cannot see
    ///    it. This is why canonicalization cannot simply be skipped for paths
    ///    that do not exist yet, which is the normal case for `write`.
    pub fn resolve_path_guarded(&self, path: &Path) -> anyhow::Result<PathBuf> {
        let resolved = self.resolve_path_for_read(path);

        // Resolve both sides of the containment check the same way: targets
        // are canonicalized above, and Windows may represent that result with
        // an extended-length path or a junction-resolved spelling.
        let working_dir = self
            .working_dir
            .as_ref()
            .map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
        let risk_ctx = crate::alphacode_command_risk::RiskContext::from_env(working_dir);
        if crate::alphacode_command_risk::is_catastrophic_target(&resolved, &risk_ctx) {
            anyhow::bail!(
                "Refusing to touch {:?}: it resolves to {}, which is a protected \
                 system, credential, or home path. Writing outside the project \
                 is not permitted.",
                path.display(),
                resolved.display()
            );
        }
        Ok(resolved)
    }
}

/// A tool that can be executed by the agent.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Tool name (must match what's sent to the API).
    fn name(&self) -> &str;

    /// Human-readable description.
    fn description(&self) -> &str;

    /// JSON Schema for the input parameters.
    fn parameters_schema(&self) -> Value;

    /// Scheduler-visible side-effect class for this specific input. Unknown and
    /// third-party tools stay serialized unless they explicitly opt into a
    /// different contract.
    fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
        ToolExecutionClass::Mutating
    }

    /// Execute the tool with the given input.
    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput>;

    /// Convert to API tool definition.
    fn to_definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            input_schema: ensure_intent_in_schema(self.parameters_schema()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_intent_adds_property_without_required() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["command"],
            "properties": {
                "command": {"type": "string"}
            }
        });
        let out = ensure_intent_in_schema(schema);
        assert!(out["properties"]["intent"].is_object());
        // intent must NOT be added to required — it is Option<String> at runtime
        let required: Vec<_> = out["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"command"));
        assert!(!required.contains(&"intent"));
    }

    #[test]
    fn ensure_intent_does_not_create_required_array() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {}
        });
        let out = ensure_intent_in_schema(schema);
        // No required array should be created just for intent
        assert!(out.get("required").is_none());
    }

    #[test]
    fn ensure_intent_preserves_existing_intent_property() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["intent"],
            "properties": {
                "intent": {"type": "string", "description": "custom"}
            }
        });
        let out = ensure_intent_in_schema(schema);
        assert_eq!(out["properties"]["intent"]["description"], "custom");
        // If a tool already has intent in required, we don't duplicate it
        assert_eq!(
            out["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v.as_str() == Some("intent"))
                .count(),
            1
        );
    }

    #[test]
    fn ensure_intent_skips_non_object_schemas() {
        let schema = serde_json::json!({"type": "string"});
        let out = ensure_intent_in_schema(schema.clone());
        assert_eq!(out, schema);
    }

    #[test]
    fn normalize_host_path_msys_single_slash() {
        // /c/Users/foo -> C:\Users\foo
        let input = "/c/Users/foo/bar.txt";
        let out = normalize_host_path(input);
        assert!(out.contains("C:\\Users\\foo\\bar.txt") || out.contains("C:/Users/foo/bar.txt"));
    }

    #[test]
    fn normalize_host_path_msys_double_slash() {
        // //c/Users/foo -> C:\Users\foo
        let input = "//c/Users/foo/bar.txt";
        let out = normalize_host_path(input);
        assert!(out.contains("C:\\Users\\foo\\bar.txt") || out.contains("C:/Users/foo/bar.txt"));
    }

    #[test]
    fn normalize_host_path_msys_uppercase_drive() {
        // /C/Users/foo -> C:\Users\foo
        let input = "/C/Users/foo/bar.txt";
        let out = normalize_host_path(input);
        assert!(out.contains("C:\\Users\\foo\\bar.txt") || out.contains("C:/Users/foo/bar.txt"));
    }

    #[test]
    fn normalize_host_path_tilde() {
        let input = "~/Documents/file.txt";
        let out = normalize_host_path(input);
        // Should expand to home dir
        if let Some(home) = dirs::home_dir() {
            let expected = home
                .join("Documents/file.txt")
                .to_string_lossy()
                .to_string();
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn normalize_host_path_tilde_only() {
        let input = "~";
        let out = normalize_host_path(input);
        if let Some(home) = dirs::home_dir() {
            assert_eq!(out, home.to_string_lossy().to_string());
        }
    }

    #[test]
    fn normalize_host_path_windows_unchanged() {
        let input = r"C:\Users\foo\bar.txt";
        let out = normalize_host_path(input);
        assert_eq!(out, input);
    }

    #[test]
    fn normalize_host_path_relative_unchanged() {
        let input = "src/lib.rs";
        let out = normalize_host_path(input);
        assert_eq!(out, input);
    }
}
