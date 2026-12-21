use crate::alphacode_agent_runtime::InterruptSignal;
use crate::alphacode_message_types::ToolDefinition;
use crate::alphacode_tool_types::ToolOutput;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Serialized into every advertised tool schema on every iteration, so
/// keep this short: it only needs to tell the model the `intent` property
/// is an optional UI label explaining why the call is being made.
pub const TOOL_INTENT_DESCRIPTION: &str = "Optional label shown in the UI to explain this call.";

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
    /// Tool call that is waiting for input. Used to associate the prompt with
    /// the correct visible tool card on connected clients.
    pub tool_call_id: String,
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

    /// A one-line, actionable description of *where* a relative path resolved.
    ///
    /// Every filesystem tool joins a caller-supplied path onto
    /// [`Self::working_dir`] via [`Self::resolve_path`], and the caller cannot
    /// see the result. When the join produces a path that does not exist, the
    /// bare OS error (`The system cannot find the path specified.`) names
    /// neither the path that was actually tried nor the base it was joined to,
    /// so a wrong prefix — `src/foo.rs` when the workspace root is already
    /// `.../Desktop` and the real path is `.../Desktop/proj/src/foo.rs` — reads
    /// as a mysterious filesystem failure rather than a path-prefix mistake.
    /// This is what makes that class of error self-correcting: it states the
    /// requested path, the effective path, and the directory the relative path
    /// was resolved against.
    pub fn path_diagnostic(&self, requested: &Path, resolved: &Path) -> String {
        let base = match &self.working_dir {
            Some(dir) => dir.display().to_string(),
            None => "<current working directory>".to_string(),
        };
        if requested.is_absolute() || requested == resolved {
            format!("path {} (working directory {})", resolved.display(), base)
        } else {
            format!(
                "path {} (resolved from {:?} against working directory {})",
                resolved.display(),
                requested.display(),
                base
            )
        }
    }
}

/// Attach the effective path and working directory to a filesystem error.
///
/// `err` is the error from an operation on `resolved` (the path after
/// [`ToolContext::resolve_path_guarded`]). The returned error keeps the
/// underlying text — so `Permission denied` still reads as such — but prefixes
/// it with the [`ToolContext::path_diagnostic`] so every file tool (`read`,
/// `write`, `edit`, `multiedit`, `apply_patch`, `patch`) reports the same,
/// debuggable failure instead of a bare "path not found" with no path in it.
/// Generic over the error type so it accepts both a raw [`std::io::Error`] and
/// an [`anyhow::Error`] already carrying nested context.
pub fn io_error_with_path<E>(
    ctx: &ToolContext,
    requested: &Path,
    resolved: &Path,
    err: E,
) -> anyhow::Error
where
    E: Into<anyhow::Error>,
{
    err.into().context(format!(
        "filesystem operation failed on {}",
        ctx.path_diagnostic(requested, resolved)
    ))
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

    fn ctx_with_working_dir(dir: &str) -> ToolContext {
        ToolContext {
            session_id: "s".into(),
            message_id: "m".into(),
            tool_call_id: "t".into(),
            working_dir: Some(PathBuf::from(dir)),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::AgentTurn,
        }
    }

    /// A relative path that resolved somewhere unexpected must say so, or the
    /// caller sees only `The system cannot find the path specified.` with no
    /// path in it and cannot tell a wrong prefix from a missing file.
    #[test]
    fn path_diagnostic_names_requested_effective_and_base() {
        let ctx = ctx_with_working_dir("C:/proj");
        let diagnostic =
            ctx.path_diagnostic(Path::new("src/main.rs"), Path::new("C:/proj/src/main.rs"));
        assert!(diagnostic.contains("C:/proj/src/main.rs"), "{diagnostic}");
        assert!(diagnostic.contains("src/main.rs"), "{diagnostic}");
        assert!(diagnostic.contains("C:/proj"), "{diagnostic}");
    }

    /// An absolute request has no join to explain, so the message must not
    /// claim one resolved "from" the caller's spelling against the base.
    #[test]
    fn path_diagnostic_omits_resolution_note_for_absolute_paths() {
        let ctx = ctx_with_working_dir("C:/proj");
        let diagnostic =
            ctx.path_diagnostic(Path::new("C:/other/x.rs"), Path::new("C:/other/x.rs"));
        assert!(diagnostic.contains("C:/other/x.rs"), "{diagnostic}");
        assert!(!diagnostic.contains("resolved from"), "{diagnostic}");
    }

    /// The wrapped error must still carry the OS text (so `Permission denied`
    /// reads as such) *and* the effective path.
    #[test]
    fn io_error_with_path_keeps_os_text_and_adds_path() {
        let ctx = ctx_with_working_dir("C:/proj");
        let err = io_error_with_path(
            &ctx,
            Path::new("src/missing.rs"),
            Path::new("C:/proj/src/missing.rs"),
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "The system cannot find the path",
            ),
        );
        let text = format!("{err:#}");
        assert!(text.contains("cannot find the path"), "{text}");
        assert!(text.contains("C:/proj/src/missing.rs"), "{text}");
    }
}
