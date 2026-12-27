//! `alphacode session export|import|search|fork`, wired to
//! `alphacode_platform::sessions`.
//!
//! The platform module owns the portable format (Markdown / JSON /
//! single-file HTML, redaction, ranked search, fork lineage); this
//! module is the conversion seam between stored sessions and that
//! format plus the CLI surface. Exports redact credential-shaped
//! strings by default; `--no-redact` is the explicit opt-out.

use super::*;
use crate::alphacode_platform::sessions::{
    ExportedMessage, SessionExport, export_json, export_markdown, export_share_html, fork_session,
    import_session, search_sessions,
};
use crate::message::{ContentBlock, Role};

const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;
/// Search scans at most this many newest session files; older
/// sessions remain reachable by id.
const MAX_SEARCH_SESSIONS: usize = 500;

/// Stored session -> portable export. Reasoning/compaction payloads
/// and image bytes are not exported (they are provider state, not
/// transcript); tool calls are summarised by name + input.
pub(super) fn session_to_export(session: &session::Session) -> SessionExport {
    let mut export = SessionExport::new(
        session.id.clone(),
        session
            .display_title()
            .unwrap_or_else(|| session.display_name())
            .to_string(),
    );
    export.created_unix = session.created_at.timestamp().max(0) as u64;
    export.model = session.model.clone();
    export.working_dir = session.working_dir.clone();
    export.forked_from = session.parent_id.clone();
    export.messages = session
        .messages
        .iter()
        .filter_map(stored_message_to_export)
        .collect();
    export
}

fn stored_message_to_export(
    message: &crate::alphacode_session_types::StoredMessage,
) -> Option<ExportedMessage> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<String> = Vec::new();
    let mut is_tool_result = false;
    for block in &message.content {
        match block {
            ContentBlock::Text { text, .. } => text_parts.push(text.clone()),
            ContentBlock::ToolUse { name, input, .. } => {
                tool_calls.push(format!("{name} {input}"));
            }
            ContentBlock::ToolResult { content, .. } => {
                is_tool_result = true;
                text_parts.push(content.clone());
            }
            ContentBlock::Image { media_type, .. } => {
                text_parts.push(format!("[image: {media_type}]"));
            }
            // Provider reasoning/compaction state is not transcript.
            _ => {}
        }
    }
    if text_parts.is_empty() && tool_calls.is_empty() {
        return None;
    }
    let role = if is_tool_result {
        "tool"
    } else {
        match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Unknown => "system",
        }
    };
    Some(ExportedMessage {
        role: role.to_string(),
        content: text_parts.join("\n"),
        tool_calls,
        timestamp_unix: message
            .timestamp
            .map(|timestamp| timestamp.timestamp().max(0) as u64),
    })
}

/// Portable export -> a fresh stored session (new id; lineage kept
/// in `parent_id` when the export was a fork).
pub(super) fn export_to_session(export: &SessionExport) -> Result<session::Session> {
    let mut session =
        session::Session::create(export.forked_from.clone(), Some(export.title.clone()));
    session.model = export.model.clone();
    if export.working_dir.is_some() {
        session.working_dir = export.working_dir.clone();
    }
    for message in &export.messages {
        let (role, content) = match message.role.as_str() {
            "assistant" => (Role::Assistant, message.content.clone()),
            "tool" => (Role::User, format!("[tool result]\n{}", message.content)),
            "system" => (Role::User, format!("[system]\n{}", message.content)),
            _ => (Role::User, message.content.clone()),
        };
        let mut text = content;
        for call in &message.tool_calls {
            text.push_str(&format!("\n[tool call: {call}]"));
        }
        session.add_message(
            role,
            vec![ContentBlock::Text {
                text,
                cache_control: None,
            }],
        );
    }
    Ok(session)
}

fn load_session_ref(session_ref: &str) -> Result<session::Session> {
    let resolved_id = session::find_session_by_name_or_id(session_ref)?;
    Ok(session::Session::load(&resolved_id)?)
}

pub fn run_session_export_command(
    session_ref: &str,
    format: &str,
    output: Option<&str>,
    no_redact: bool,
) -> Result<()> {
    let session = load_session_ref(session_ref)?;
    let export = session_to_export(&session);
    let redact = !no_redact;
    let rendered = match format.trim().to_ascii_lowercase().as_str() {
        "md" | "markdown" => export_markdown(&export, redact),
        "json" => export_json(&export, redact).map_err(anyhow::Error::msg)?,
        "html" => export_share_html(&export, redact),
        other => anyhow::bail!("unknown export format `{other}` (valid: md, json, html)"),
    };
    match output {
        Some(path) => {
            std::fs::write(path, &rendered)
                .with_context(|| format!("could not write export to {path}"))?;
            println!(
                "Exported session {} ({} messages, {} format{}) to {path}",
                session.id,
                export.messages.len(),
                format,
                if redact {
                    ", redacted"
                } else {
                    ", NOT redacted"
                }
            );
        }
        None => print!("{rendered}"),
    }
    Ok(())
}

pub fn run_session_import_command(path: &str) -> Result<()> {
    let metadata =
        std::fs::metadata(path).with_context(|| format!("could not read session file {path}"))?;
    if metadata.len() > MAX_IMPORT_BYTES {
        anyhow::bail!(
            "session file is {} bytes; import is bounded at {MAX_IMPORT_BYTES}",
            metadata.len()
        );
    }
    let bytes =
        std::fs::read(path).with_context(|| format!("could not read session file {path}"))?;
    let export = import_session(&bytes).map_err(anyhow::Error::msg)?;
    let mut session = export_to_session(&export)?;
    session.save()?;
    crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
    println!(
        "Imported {} messages as session {} (\"{}\"). Resume with: alphacode --resume {}",
        export.messages.len(),
        session.id,
        export.title,
        session.id
    );
    Ok(())
}

pub fn run_session_search_command(query: &str, limit: usize, json: bool) -> Result<()> {
    let sessions_dir = storage::alphacode_dir()?.join("sessions");
    let mut paths: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if sessions_dir.exists() {
        for entry in std::fs::read_dir(&sessions_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let modified = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                paths.push((modified, path));
            }
        }
    }
    paths.sort_by(|a, b| b.0.cmp(&a.0));
    paths.truncate(MAX_SEARCH_SESSIONS);
    let mut exports = Vec::new();
    for (_, path) in paths {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // Corrupt/foreign files are skipped, never fatal to search.
        if let Ok(session) = session::Session::load(stem) {
            exports.push(session_to_export(&session));
        }
    }
    let hits = search_sessions(&exports, query, limit.max(1));
    if json {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|hit| {
                serde_json::json!({
                    "session_id": hit.session_id,
                    "title": hit.title,
                    "score": hit.score,
                    "message_index": hit.message_index,
                    "snippet": hit.snippet,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if hits.is_empty() {
        println!(
            "No sessions match `{query}` (searched {} newest).",
            exports.len()
        );
    } else {
        for hit in &hits {
            println!(
                "{}  {}  (score {})\n    {}",
                hit.session_id,
                hit.title,
                hit.score,
                hit.snippet.replace('\n', " ")
            );
        }
    }
    Ok(())
}

pub fn run_session_fork_command(session_ref: &str, at_message: Option<usize>) -> Result<()> {
    let session = load_session_ref(session_ref)?;
    let export = session_to_export(&session);
    let at = at_message.unwrap_or(export.messages.len());
    // The stored fork gets its own memorable id from Session::create;
    // the platform fork validates the point and records lineage.
    let fork = fork_session(&export, at, "pending").map_err(anyhow::Error::msg)?;
    let mut forked = export_to_session(&fork)?;
    forked.append_fork_notice(&session.id, session.display_name());
    forked.save()?;
    crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
    println!(
        "Forked session {} at message {at} into {} ({} messages). Resume with: alphacode --resume {}",
        session.id,
        forked.id,
        fork.messages.len(),
        forked.id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_import_round_trip_preserves_turns() {
        let mut session = session::Session::create(None, Some("Round trip".to_string()));
        session.model = Some("acme/large".to_string());
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "fix the parser".to_string(),
                cache_control: None,
            }],
        );
        session.add_message(
            Role::Assistant,
            vec![
                ContentBlock::Text {
                    text: "done".to_string(),
                    cache_control: None,
                },
                ContentBlock::ToolUse {
                    id: "t1".to_string(),
                    name: "edit".to_string(),
                    input: serde_json::json!({"path": "src/parser.rs"}),
                    thought_signature: None,
                },
            ],
        );
        let export = session_to_export(&session);
        assert_eq!(export.messages.len(), 2);
        assert_eq!(export.messages[0].role, "user");
        assert!(export.messages[1].tool_calls[0].starts_with("edit "));

        let json = export_json(&export, false).unwrap();
        let imported = import_session(json.as_bytes()).unwrap();
        let restored = export_to_session(&imported).unwrap();
        assert_eq!(restored.messages.len(), 2);
        assert_eq!(restored.model.as_deref(), Some("acme/large"));
        assert_ne!(restored.id, session.id);
    }
}
