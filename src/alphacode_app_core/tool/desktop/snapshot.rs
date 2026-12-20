//! Compact snapshot formatting for LLM consumption.
//!
//! Converts the accessibility tree into a structured, context-efficient
//! representation that the agent can reason over without consuming excessive
//! tokens.

use super::backend::{SnapshotResult, WindowSnapshot};
use super::element::ElementInfo;
use super::security;
use std::collections::{HashMap, HashSet};

/// Format a snapshot result into a compact, readable string.
pub fn format_snapshot(result: &SnapshotResult, depth: usize, interactive_only: bool) -> String {
    let mut lines = Vec::new();

    lines.push(format!(
        "Application: {} ({} window(s), {} element(s))\n",
        result.application_name,
        result.windows.len(),
        result.element_count
    ));

    if result.windows.is_empty() {
        lines.push("No windows found. The application may not have visible windows.".to_string());
        return lines.join("");
    }

    for window in &result.windows {
        lines.push(format_window(window, depth, interactive_only));
    }

    if result.truncated {
        lines.push(format!(
            "Snapshot reached the element collection limit after {} elements; results may be incomplete. Narrow the application/window scope or use find to target a smaller set.",
            result.element_count
        ));
    }

    // Add usage hint
    lines.push(String::new());
    // Name the real invocation form. The tool is action-dispatched, so telling
    // the model to call `desktop_find` sent it at a tool that does not exist.
    lines.push(
        "Use element_id from above with desktop action='click'/'focus'/'type' to interact. \
         Use desktop action='find' with role/name to search for specific elements."
            .to_string(),
    );

    lines.join("\n")
}

fn format_window(window: &WindowSnapshot, depth: usize, interactive_only: bool) -> String {
    let mut lines = Vec::new();

    lines.push(format!(
        "Window: \"{}\"\n",
        security::sanitize_for_llm(&window.title)
    ));

    if window.elements.is_empty() {
        lines.push("  (no elements)\n".to_string());
        return lines.join("");
    }

    // Group in one pass. Accessibility trees can contain many repeated roles;
    // finding unique roles with Vec::contains and filtering the full element
    // list once per role made snapshot formatting O(elements × roles).
    let mut role_order: Vec<&str> = Vec::new();
    let mut seen_roles: HashSet<&str> = HashSet::new();
    let mut role_groups: HashMap<&str, Vec<&ElementInfo>> = HashMap::new();
    for elem in &window.elements {
        let role = elem.role.as_str();
        if seen_roles.insert(role) {
            role_order.push(role);
        }
        role_groups.entry(role).or_default().push(elem);
    }

    // Prioritize interactive roles
    let priority_roles = [
        "Button",
        "TextField",
        "TextArea",
        "ComboBox",
        "CheckBox",
        "RadioButton",
        "Link",
        "Tab",
        "MenuItem",
        "Switch",
        "Slider",
    ];

    let mut sorted_roles = role_order;
    sorted_roles.sort_by_cached_key(|role| {
        priority_roles
            .iter()
            .position(|priority| priority == role)
            .unwrap_or(999)
    });

    let mut emitted = 0usize;
    for role in &sorted_roles {
        if let Some(elems) = role_groups.get(role) {
            for elem in elems {
                if interactive_only && !is_interactive_role(role) {
                    continue;
                }
                if emitted >= MAX_FORMATTED_ELEMENTS {
                    lines.push(format!(
                        "  … snapshot display limited to {MAX_FORMATTED_ELEMENTS} elements"
                    ));
                    lines.push(String::new());
                    return lines.join("\n");
                }
                emitted += 1;
                // Sanitize element names to prevent prompt injection via UI text
                let name = elem
                    .name
                    .as_deref()
                    .map(security::sanitize_for_llm)
                    .unwrap_or_default();
                let id = &elem.element_id;

                // Compact format: [role] name (id)
                let line = if name.is_empty() {
                    format!("  [{role}] ({id})")
                } else {
                    format!("  [{role}] {name} ({id})")
                };

                lines.push(format!(
                    "{}{}",
                    "  ".repeat(depth.min(20)),
                    line.trim_start()
                ));

                // Bounds and state make screenshot fallback and safe target
                // selection much more reliable without another get_element call.
                let mut details = Vec::new();
                if elem.states != "normal" {
                    details.push(format!(
                        "state: {}",
                        security::sanitize_for_llm(&elem.states)
                    ));
                }
                if let Some(bounds) = elem.bounds.as_deref() {
                    details.push(format!("bounds: {}", security::sanitize_for_llm(bounds)));
                }
                if !elem.actions.is_empty() {
                    details.push(format!(
                        "actions: {}",
                        security::sanitize_for_llm(&elem.actions.join(", "))
                    ));
                }
                if !details.is_empty() {
                    lines.push(format!("    {}", details.join(" | ")));
                }

                // Add value if present and different from name
                if let Some(ref value) = elem.value
                    && Some(value.as_str()) != elem.name.as_deref()
                {
                    lines.push(format!(
                        "    value: {}",
                        truncate(&security::sanitize_desktop_value(value), 80)
                    ));
                }

                // Add description if present
                if let Some(ref desc) = elem.description {
                    lines.push(format!(
                        "    desc: {}",
                        truncate(&security::sanitize_for_llm(desc), 80)
                    ));
                }
            }
        }
    }

    lines.push(String::new());
    lines.join("\n")
}

const MAX_FORMATTED_ELEMENTS: usize = 500;

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role,
        "Button"
            | "TextField"
            | "TextArea"
            | "ComboBox"
            | "CheckBox"
            | "RadioButton"
            | "Link"
            | "Tab"
            | "MenuItem"
            | "Switch"
            | "Slider"
    )
}

/// Truncate a string to max_chars, adding "..." if truncated.
pub(super) fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        const MARKER: &str = "...";
        let marker_len = MARKER.chars().count();
        if max_chars <= marker_len {
            return MARKER.chars().take(max_chars).collect();
        }
        let mut truncated: String = s.chars().take(max_chars - marker_len).collect();
        truncated.push_str(MARKER);
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_app_core::tool::desktop::backend::SnapshotResult;

    #[test]
    fn format_empty_snapshot() {
        let result = SnapshotResult {
            application_name: "TestApp".to_string(),
            windows: vec![],
            element_count: 0,
            truncated: false,
        };
        let formatted = format_snapshot(&result, 8, false);
        assert!(formatted.contains("TestApp"));
        assert!(formatted.contains("No windows"));
    }

    #[test]
    fn format_snapshot_with_elements() {
        let result = SnapshotResult {
            application_name: "TestApp".to_string(),
            windows: vec![WindowSnapshot {
                title: "Main Window".to_string(),
                elements: vec![
                    ElementInfo {
                        element_id: "desk_00001".to_string(),
                        role: "Button".to_string(),
                        name: Some("Save".to_string()),
                        value: None,
                        description: None,
                        bounds: None,
                        states: "enabled".to_string(),
                        actions: vec!["press".to_string()],
                        app_name: None,
                        stable_id: None,
                    },
                    ElementInfo {
                        element_id: "desk_00002".to_string(),
                        role: "TextField".to_string(),
                        name: Some("Search".to_string()),
                        value: None,
                        description: Some("Enter search query".to_string()),
                        bounds: None,
                        states: "enabled, focused".to_string(),
                        actions: vec!["type_text".to_string()],
                        app_name: None,
                        stable_id: None,
                    },
                ],
            }],
            element_count: 2,
            truncated: false,
        };
        let formatted = format_snapshot(&result, 8, false);
        assert!(formatted.contains("Main Window"));
        assert!(formatted.contains("[Button] Save"));
        assert!(formatted.contains("[TextField] Search"));
        assert!(formatted.contains("desk_00001"));
    }

    #[test]
    fn truncate_short_string() {
        assert_eq!(truncate("hello", 10), "hello");
    }

    #[test]
    fn truncate_long_string() {
        let result = truncate("this is a very long string that should be truncated", 20);
        assert!(result.chars().count() <= 20);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn truncate_unicode_string_within_character_limit() {
        let result = truncate("界界界界界", 4);
        assert_eq!(result, "界...");
        assert_eq!(result.chars().count(), 4);
    }
}
