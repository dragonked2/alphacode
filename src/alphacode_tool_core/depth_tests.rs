//! Depth tests for tool dispatch primitives: schema decoration, the
//! scheduler-visible execution class contract, `ToolContext` path
//! resolution (lexical, read, and guarded), and error diagnostics.
//!
//! The inline suite pins the intent-property basics and the engagement
//! grant refusal; this file pins the surrounding table: every schema shape
//! the decorator must leave alone, every resolver boundary, and the trait
//! defaults a third-party tool inherits.

use super::{
    TOOL_INTENT_DESCRIPTION, Tool, ToolContext, ToolExecutionClass, ToolExecutionMode,
    ensure_intent_in_schema, intent_schema_property, io_error_with_path,
};
use crate::alphacode_tool_types::ToolOutput;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn ctx(working_dir: Option<PathBuf>) -> ToolContext {
    ToolContext {
        session_id: "session-1".to_string(),
        message_id: "message-1".to_string(),
        tool_call_id: "call-1".to_string(),
        working_dir,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::AgentTurn,
    }
}

// ---------------------------------------------------------------------------
// Intent schema decoration
// ---------------------------------------------------------------------------

#[test]
fn depth_intent_schema_property_shape_is_stable() {
    // Serialized into every advertised tool schema on every iteration;
    // the shape and the exact description are part of the wire surface.
    assert_eq!(
        intent_schema_property(),
        json!({"type": "string", "description": TOOL_INTENT_DESCRIPTION})
    );
    assert_eq!(
        TOOL_INTENT_DESCRIPTION,
        "Optional label shown in the UI to explain this call."
    );
}

#[test]
fn depth_ensure_intent_creates_properties_on_bare_object_schema() {
    let out = ensure_intent_in_schema(json!({"type": "object"}));
    assert_eq!(out["properties"]["intent"], intent_schema_property());
    assert!(out.get("required").is_none());
}

#[test]
fn depth_ensure_intent_infers_object_schema_from_properties() {
    // No explicit "type": a properties map still marks an object schema.
    let out = ensure_intent_in_schema(json!({
        "properties": {"command": {"type": "string"}}
    }));
    assert_eq!(out["properties"]["intent"], intent_schema_property());
    assert_eq!(out["properties"]["command"], json!({"type": "string"}));
}

#[test]
fn depth_ensure_intent_leaves_non_object_schemas_untouched() {
    for schema in [
        json!({"type": "string"}),
        json!({"type": "array", "items": {"type": "string"}}),
        json!({"type": "number"}),
        json!({"type": "boolean"}),
        json!({"description": "no type, no properties"}),
        json!({}),
        json!("object"),
        json!(42),
        json!(true),
        Value::Null,
        json!([]),
    ] {
        assert_eq!(
            ensure_intent_in_schema(schema.clone()),
            schema,
            "non-object schema must pass through unchanged: {schema}"
        );
    }
}

#[test]
fn depth_ensure_intent_preserves_everything_else() {
    let schema = json!({
        "type": "object",
        "title": "bash",
        "additionalProperties": false,
        "required": ["command", "timeout"],
        "properties": {
            "command": {"type": "string", "description": "the command"},
            "timeout": {"type": "integer", "default": 30}
        }
    });
    let out = ensure_intent_in_schema(schema);
    assert_eq!(out["title"], "bash");
    assert_eq!(out["additionalProperties"], false);
    assert_eq!(out["required"], json!(["command", "timeout"]));
    assert_eq!(
        out["properties"]["command"],
        json!({"type": "string", "description": "the command"})
    );
    assert_eq!(
        out["properties"]["timeout"],
        json!({"type": "integer", "default": 30})
    );
    assert_eq!(out["properties"]["intent"], intent_schema_property());
}

#[test]
fn depth_ensure_intent_is_idempotent() {
    let once = ensure_intent_in_schema(json!({
        "type": "object",
        "properties": {"command": {"type": "string"}}
    }));
    let twice = ensure_intent_in_schema(once.clone());
    assert_eq!(once, twice);
}

#[test]
fn depth_ensure_intent_never_overwrites_a_declared_intent() {
    // Whatever a tool declared for `intent` wins, even a non-object
    // schema fragment: the decorator only fills a vacancy.
    for declared in [
        json!({"type": "string", "description": "custom label"}),
        json!({"type": "integer"}),
        Value::Null,
        json!(false),
    ] {
        let out = ensure_intent_in_schema(json!({
            "type": "object",
            "properties": {"intent": declared}
        }));
        assert_eq!(out["properties"]["intent"], declared);
    }
}

#[test]
fn depth_ensure_intent_tolerates_malformed_properties() {
    // A properties value that is not an object cannot gain a key; the
    // schema passes through instead of panicking or being rewritten.
    for properties in [json!("nope"), json!([]), json!(7), Value::Null] {
        let schema = json!({"type": "object", "properties": properties});
        assert_eq!(ensure_intent_in_schema(schema.clone()), schema);
    }
}

// ---------------------------------------------------------------------------
// Tool trait defaults and execution classes
// ---------------------------------------------------------------------------

struct DummyTool {
    schema: Value,
    class: Option<ToolExecutionClass>,
}

#[async_trait::async_trait]
impl Tool for DummyTool {
    fn name(&self) -> &str {
        "dummy"
    }

    fn description(&self) -> &str {
        "a test tool"
    }

    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }

    fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
        self.class.unwrap_or(ToolExecutionClass::Mutating)
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> anyhow::Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

/// A tool that overrides nothing optional: it must inherit the
/// conservative defaults.
struct MinimalTool;

#[async_trait::async_trait]
impl Tool for MinimalTool {
    fn name(&self) -> &str {
        "minimal"
    }

    fn description(&self) -> &str {
        "minimal"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> anyhow::Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

#[test]
fn depth_tool_defaults_are_conservative() {
    // Unknown and third-party tools stay serialized: the default class is
    // Mutating, never ReadOnly, whatever the input looks like.
    let tool = MinimalTool;
    for input in [json!({}), json!({"path": "src/main.rs"}), Value::Null] {
        assert_eq!(tool.execution_class(&input), ToolExecutionClass::Mutating);
    }
}

#[test]
fn depth_tool_definition_carries_name_description_and_intent() {
    let tool = DummyTool {
        schema: json!({
            "type": "object",
            "required": ["command"],
            "properties": {"command": {"type": "string"}}
        }),
        class: None,
    };
    let definition = tool.to_definition();
    assert_eq!(definition.name, "dummy");
    assert_eq!(definition.description, "a test tool");
    assert_eq!(
        definition.input_schema["properties"]["intent"],
        intent_schema_property()
    );
    // The declared schema is decorated, not replaced.
    assert_eq!(definition.input_schema["required"], json!(["command"]));
    assert_eq!(
        definition.input_schema["properties"]["command"],
        json!({"type": "string"})
    );
}

#[test]
fn depth_execution_classes_are_distinct_and_copyable() {
    let classes = [
        ToolExecutionClass::ReadOnly,
        ToolExecutionClass::Mutating,
        ToolExecutionClass::Exclusive,
        ToolExecutionClass::Background,
        ToolExecutionClass::ExternalEffect,
    ];
    for (index, class) in classes.iter().enumerate() {
        for (other_index, other) in classes.iter().enumerate() {
            assert_eq!(class == other, index == other_index);
        }
        // Copy: using the value does not consume it.
        let copied = *class;
        assert_eq!(copied, *class);
    }
    // A tool may opt into any class per input.
    for class in classes {
        let tool = DummyTool {
            schema: json!({"type": "object"}),
            class: Some(class),
        };
        assert_eq!(tool.execution_class(&json!({})), class);
    }
}

#[test]
fn depth_execution_modes_are_distinct() {
    assert_ne!(ToolExecutionMode::AgentTurn, ToolExecutionMode::Direct);
    assert_eq!(ToolExecutionMode::AgentTurn, ToolExecutionMode::AgentTurn);
}

// ---------------------------------------------------------------------------
// ToolContext construction and subcalls
// ---------------------------------------------------------------------------

#[test]
fn depth_for_subcall_changes_only_the_call_id() {
    let parent = ctx(Some(PathBuf::from("/work/proj")));
    let child = parent.for_subcall("call-2".to_string());
    assert_eq!(child.tool_call_id, "call-2");
    assert_eq!(child.session_id, parent.session_id);
    assert_eq!(child.message_id, parent.message_id);
    assert_eq!(child.working_dir, parent.working_dir);
    assert_eq!(child.execution_mode, parent.execution_mode);
    assert!(child.stdin_request_tx.is_none());
    assert!(child.graceful_shutdown_signal.is_none());
    // The parent is untouched.
    assert_eq!(parent.tool_call_id, "call-1");
}

#[test]
fn depth_resolve_path_lexical_join_rules() {
    let with_dir = ctx(Some(PathBuf::from("/work/proj")));
    assert_eq!(
        with_dir.resolve_path(Path::new("src/main.rs")),
        PathBuf::from("/work/proj/src/main.rs")
    );
    // Absolute paths ignore the working directory.
    assert_eq!(
        with_dir.resolve_path(Path::new("/elsewhere/file.rs")),
        PathBuf::from("/elsewhere/file.rs")
    );
    // The lexical join does not collapse traversal; that is the guarded
    // resolver's job, and callers that need containment must use it.
    assert_eq!(
        with_dir.resolve_path(Path::new("../outside.rs")),
        PathBuf::from("/work/proj/../outside.rs")
    );

    let without_dir = ctx(None);
    assert_eq!(
        without_dir.resolve_path(Path::new("src/main.rs")),
        PathBuf::from("src/main.rs")
    );
    assert_eq!(
        without_dir.resolve_path(Path::new("/elsewhere/file.rs")),
        PathBuf::from("/elsewhere/file.rs")
    );
}

// ---------------------------------------------------------------------------
// Read and guarded resolvers (real filesystem, temp dirs)
// ---------------------------------------------------------------------------

#[test]
fn depth_resolve_path_for_read_canonicalizes_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "hello").unwrap();
    let context = ctx(Some(dir.path().to_path_buf()));

    assert_eq!(
        context.resolve_path_for_read(Path::new("notes.txt")),
        file.canonicalize().unwrap()
    );
    // Traversal spellings of the same file resolve to the same place.
    assert_eq!(
        context.resolve_path_for_read(Path::new("./notes.txt")),
        file.canonicalize().unwrap()
    );
    // A not-yet-existing tail is re-attached under the canonical parent.
    let resolved = context.resolve_path_for_read(Path::new("new/deep/file.txt"));
    assert_eq!(
        resolved,
        dir.path()
            .canonicalize()
            .unwrap()
            .join("new")
            .join("deep")
            .join("file.txt")
    );
}

#[test]
fn depth_resolve_path_guarded_allows_in_tree_paths() {
    let dir = tempfile::tempdir().unwrap();
    let context = ctx(Some(dir.path().to_path_buf()));
    let existing = dir.path().join("src.rs");
    std::fs::write(&existing, "fn main() {}").unwrap();

    assert_eq!(
        context.resolve_path_guarded(Path::new("src.rs")).unwrap(),
        existing.canonicalize().unwrap()
    );
    // Writing a new file in a new subdirectory is the normal case.
    let resolved = context
        .resolve_path_guarded(Path::new("generated/out.rs"))
        .unwrap();
    assert_eq!(
        resolved,
        dir.path()
            .canonicalize()
            .unwrap()
            .join("generated")
            .join("out.rs")
    );
    // The working directory itself is touchable.
    assert!(context.resolve_path_guarded(Path::new(".")).is_ok());
}

#[cfg(unix)]
#[test]
fn depth_resolve_path_guarded_refuses_protected_system_paths() {
    let dir = tempfile::tempdir().unwrap();
    let context = ctx(Some(dir.path().to_path_buf()));
    for path in ["/etc/passwd", "/etc", "/usr/bin/tool", "/"] {
        let error = context
            .resolve_path_guarded(Path::new(path))
            .expect_err("protected path must be refused");
        assert!(error.to_string().contains("protected"), "{path}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn depth_resolve_path_guarded_follows_symlinks_before_checking() {
    let dir = tempfile::tempdir().unwrap();
    let context = ctx(Some(dir.path().to_path_buf()));

    // A symlink inside the tree pointing at a protected tree does not
    // launder the target.
    let escape = dir.path().join("escape");
    std::os::unix::fs::symlink("/etc", &escape).unwrap();
    assert!(
        context
            .resolve_path_guarded(Path::new("escape/passwd"))
            .is_err()
    );

    // A symlink to an ordinary in-tree directory stays usable, and the
    // resolved path names the real location.
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let resolved = context
        .resolve_path_guarded(Path::new("alias/new.txt"))
        .unwrap();
    assert_eq!(resolved, real.canonicalize().unwrap().join("new.txt"));
}

#[test]
fn depth_resolve_path_guarded_without_working_dir_still_checks() {
    // No working directory means relative paths resolve against the
    // process directory for canonicalization, but an absolute protected
    // target is refused either way (Unix spelling).
    #[cfg(unix)]
    {
        let context = ctx(None);
        assert!(
            context
                .resolve_path_guarded(Path::new("/etc/passwd"))
                .is_err()
        );
    }
    // A temp file by absolute path is allowed with no working directory.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("free.txt");
    std::fs::write(&file, "x").unwrap();
    let context = ctx(None);
    assert_eq!(
        context.resolve_path_guarded(&file).unwrap(),
        file.canonicalize().unwrap()
    );
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[test]
fn depth_path_diagnostic_without_working_dir() {
    let context = ctx(None);
    let diagnostic = context.path_diagnostic(
        Path::new("src/main.rs"),
        Path::new("/somewhere/src/main.rs"),
    );
    assert!(
        diagnostic.contains("/somewhere/src/main.rs"),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("src/main.rs"), "{diagnostic}");
    assert!(
        diagnostic.contains("<current working directory>"),
        "{diagnostic}"
    );
}

#[test]
fn depth_path_diagnostic_omits_note_when_nothing_was_joined() {
    let context = ctx(Some(PathBuf::from("/work/proj")));
    // Requested and resolved spellings identical: no resolution story.
    let diagnostic = context.path_diagnostic(Path::new("file.rs"), Path::new("file.rs"));
    assert_eq!(diagnostic, "path file.rs (working directory /work/proj)");
}

#[test]
fn depth_io_error_with_path_wraps_anyhow_and_io_errors() {
    let context = ctx(Some(PathBuf::from("/work/proj")));

    let from_io = io_error_with_path(
        &context,
        Path::new("src/missing.rs"),
        Path::new("/work/proj/src/missing.rs"),
        std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"),
    );
    let text = format!("{from_io:#}");
    assert!(text.contains("filesystem operation failed"), "{text}");
    assert!(text.contains("/work/proj/src/missing.rs"), "{text}");
    assert!(text.contains("no such file"), "{text}");
    // The underlying error remains in the chain for downcasting.
    assert!(
        from_io
            .chain()
            .any(|cause| cause.downcast_ref::<std::io::Error>().is_some()),
        "{text}"
    );

    let from_anyhow = io_error_with_path(
        &context,
        Path::new("src/missing.rs"),
        Path::new("/work/proj/src/missing.rs"),
        anyhow::anyhow!("parse failed at line 3"),
    );
    let text = format!("{from_anyhow:#}");
    assert!(text.contains("parse failed at line 3"), "{text}");
    assert!(text.contains("/work/proj/src/missing.rs"), "{text}");
}
