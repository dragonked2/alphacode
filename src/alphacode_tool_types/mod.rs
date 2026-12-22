#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub output: String,
    pub title: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub images: Vec<ToolImage>,
}

#[derive(Debug, Clone)]
pub struct ToolImage {
    pub media_type: String,
    pub data: String,
    pub label: Option<String>,
}

impl ToolOutput {
    pub fn new(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            title: None,
            metadata: None,
            images: Vec::new(),
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set a compact title that identifies the files changed by a tool.
    ///
    /// File-mutating tools use the title in the activity row and completion
    /// event. Keep the first few paths visible rather than collapsing a
    /// multi-file operation to an opaque count such as "3 files".
    pub fn with_file_paths<I, P>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<str>,
    {
        let mut unique_paths = Vec::new();
        for path in paths {
            let path = path.as_ref().trim();
            if !path.is_empty() && !unique_paths.iter().any(|seen| seen == path) {
                unique_paths.push(path.to_string());
            }
        }

        if unique_paths.is_empty() {
            return self;
        }

        let displayed = unique_paths
            .iter()
            .take(3)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut title = displayed.join(", ");
        if unique_paths.len() > displayed.len() {
            title.push_str(&format!(", +{} more", unique_paths.len() - displayed.len()));
        }
        self.title = Some(title);
        self
    }

    pub fn with_metadata(mut self, metadata: serde_json::Value) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Report a confirmed on-disk result before verbose tool output can be
    /// truncated. Call only after the write has succeeded.
    pub fn with_saved_file(mut self, path: &std::path::Path) -> Self {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let location = absolute.to_string_lossy().into_owned();
        self.output = format!("Saved file: {location}\n{}", self.output);
        let metadata = self.metadata.get_or_insert_with(|| serde_json::json!({}));
        if let Some(object) = metadata.as_object_mut() {
            let paths = object
                .entry("saved_paths")
                .or_insert_with(|| serde_json::json!([]));
            if let Some(paths) = paths.as_array_mut()
                && !paths
                    .iter()
                    .any(|path| path.as_str() == Some(location.as_str()))
            {
                paths.push(serde_json::Value::String(location));
            }
        }
        self
    }

    pub fn with_image(mut self, media_type: impl Into<String>, data: impl Into<String>) -> Self {
        self.images.push(ToolImage {
            media_type: media_type.into(),
            data: data.into(),
            label: None,
        });
        self
    }

    pub fn with_labeled_image(
        mut self,
        media_type: impl Into<String>,
        data: impl Into<String>,
        label: impl Into<String>,
    ) -> Self {
        self.images.push(ToolImage {
            media_type: media_type.into(),
            data: data.into(),
            label: Some(label.into()),
        });
        self
    }
}

/// Resolve tool name aliases to their canonical internal names.
///
/// Providers can present tools with Claude Code aliases (e.g. `file_grep`,
/// `shell_exec`) or API namespace prefixes (e.g. `functions.bash`). Models can
/// repeat those names in sub-tool calls such as `batch`, while our registry
/// uses canonical internal names (`alphagrep`, `bash`). This mapping ensures
/// all of those forms resolve correctly.
///
/// This lives in `alphacode-tool-types` (rather than the tool `Registry`) so that
/// low-level crates such as config can normalize tool names without depending
/// on the full tool subsystem.
pub fn resolve_tool_name(name: &str) -> &str {
    // Some function-calling APIs expose a recipient such as `functions.bash`.
    // Models occasionally preserve that transport namespace when constructing
    // a nested tool call, especially inside `batch`.
    let name = name.strip_prefix("functions.").unwrap_or(name);

    match name {
        "communicate" => "swarm",
        "task" | "task_runner" => "subagent",
        "launch" => "open",
        "shell" => "bash",
        "shell_exec" => "bash",
        "read_file" => "read",
        "file_read" => "read",
        "write_file" => "write",
        "file_write" => "write",
        "edit_file" => "edit",
        "file_edit" => "edit",
        // The native grep tool was removed in favor of alphagrep, but models
        // still frequently call `grep` (and OAuth's `file_grep`). alphagrep's
        // grep mode accepts `pattern` as an alias for `query`, so these calls
        // work as-is.
        "grep" | "file_grep" => "alphagrep",
        // The wire-level HTTP tool registers as `http`; guidance and
        // models long called it `rawhttp`, which planned fine and then
        // failed at execute as an unknown tool.
        "rawhttp" | "raw_http" => "http",
        "skill" | "Skill" => "skill_manage",
        "todoread" | "todowrite" | "todo_read" | "todo_write" | "todos" => "todo",
        "diagnose" | "health" | "diagnostics" => "doctor",
        // The Anthropic OAuth surface advertises PascalCase tool names and
        // reverse-maps them provider-side for top-level calls, but nested
        // `batch` subcall names bypass that mapping and resolve here (issue
        // #486). Keep these in sync with anthropic_map_tool_name_from_oauth.
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "Grep" => "alphagrep",
        "Agent" => "subagent",
        "ScheduleWakeup" => "schedule",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolOutput, resolve_tool_name};

    #[test]
    fn file_titles_keep_touched_paths_visible() {
        let output = ToolOutput::new("changed")
            .with_file_paths(["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"]);
        assert_eq!(
            output.title.as_deref(),
            Some("src/a.rs, src/b.rs, src/c.rs, +1 more")
        );
    }

    #[test]
    fn file_titles_deduplicate_and_ignore_empty_paths() {
        let output =
            ToolOutput::new("changed").with_file_paths(["", "src/a.rs", "src/a.rs", "src/b.rs"]);
        assert_eq!(output.title.as_deref(), Some("src/a.rs, src/b.rs"));
    }

    #[test]
    fn resolve_tool_name_strips_function_namespace_before_alias_resolution() {
        assert_eq!(resolve_tool_name("functions.bash"), "bash");
        assert_eq!(resolve_tool_name("functions.shell_exec"), "bash");
        assert_eq!(resolve_tool_name("functions.file_grep"), "alphagrep");
    }

    #[test]
    fn resolve_tool_name_does_not_strip_unrecognized_namespaces() {
        assert_eq!(
            resolve_tool_name("mcp.functions.bash"),
            "mcp.functions.bash"
        );
    }

    #[test]
    fn resolve_tool_name_maps_pascalcase_oauth_aliases() {
        // Anthropic OAuth advertises PascalCase names; batch subcalls resolve
        // through here rather than the provider-side reverse map (issue #486).
        assert_eq!(resolve_tool_name("Read"), "read");
        assert_eq!(resolve_tool_name("Bash"), "bash");
        assert_eq!(resolve_tool_name("Write"), "write");
        assert_eq!(resolve_tool_name("Edit"), "edit");
        assert_eq!(resolve_tool_name("Grep"), "alphagrep");
        assert_eq!(resolve_tool_name("Agent"), "subagent");
        assert_eq!(resolve_tool_name("ScheduleWakeup"), "schedule");
        assert_eq!(resolve_tool_name("Skill"), "skill_manage");
        assert_eq!(resolve_tool_name("functions.Read"), "read");
    }
}
