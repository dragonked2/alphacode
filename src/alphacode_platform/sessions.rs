//! Session export/import, share files, search, and fork/branch.
//!
//! Sessions are the user's work product; they must be portable. Export
//! produces Markdown (readable anywhere) or JSON (lossless re-import),
//! import accepts either, share renders a single self-contained HTML file
//! (no external assets, no tracking), search ranks across titles and
//! message bodies, and fork branches a session at a message boundary with
//! lineage recorded. Exports redact credential-shaped strings by default:
//! a shared transcript must not become a credential leak.

use serde::{Deserialize, Serialize};

pub const EXPORT_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportedMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionExport {
    pub format_version: u32,
    pub session_id: String,
    pub title: String,
    pub created_unix: u64,
    pub model: Option<String>,
    pub working_dir: Option<String>,
    /// Parent session id when this session is a fork/branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// Message index in the parent where the fork diverged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_point: Option<usize>,
    pub messages: Vec<ExportedMessage>,
}

impl SessionExport {
    pub fn new(session_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            format_version: EXPORT_FORMAT_VERSION,
            session_id: session_id.into(),
            title: title.into(),
            created_unix: 0,
            model: None,
            working_dir: None,
            forked_from: None,
            fork_point: None,
            messages: Vec::new(),
        }
    }
    pub fn user_turns(&self) -> usize {
        self.messages.iter().filter(|m| m.role == "user").count()
    }
}

// ── Redaction ───────────────────────────────────────────────────────────────

/// Replace credential-shaped substrings. Conservative patterns: bearer
/// tokens, `key=value` secrets, and well-known token prefixes. Applied to
/// exports/shares unless the user explicitly opts out.
pub fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in text.split_inclusive(|c: char| c.is_whitespace()) {
        out.push_str(&redact_token(token));
    }
    out
}

fn redact_token(token: &str) -> String {
    let trimmed = token.trim_end();
    let suffix = &token[trimmed.len()..];
    let lower = trimmed.to_ascii_lowercase();
    // key=value / key: value shapes
    for key in [
        "api_key",
        "apikey",
        "api-key",
        "token",
        "secret",
        "password",
        "authorization",
    ] {
        if lower.starts_with(key)
            && trimmed[key.len()..].starts_with(['=', ':'])
            && trimmed.len() > key.len() + 4
        {
            return format!("{}=<redacted>{suffix}", &trimmed[..key.len()]);
        }
    }
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "AIza",
        "ya29.",
        "glpat-",
    ];
    let bare = trimmed.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '(' | ')' | ',' | ';'));
    if PREFIXES.iter().any(|p| bare.starts_with(p)) && bare.len() >= 16 {
        return format!("<redacted>{suffix}");
    }
    if lower == "bearer" {
        return token.to_string(); // the following token is caught by shape below
    }
    // Long opaque tokens (mixed alnum + -/_ , no spaces) look like keys.
    if bare.len() >= 40
        && bare
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && bare.chars().any(|c| c.is_ascii_digit())
        && bare.chars().any(|c| c.is_ascii_alphabetic())
        && !bare.contains('.')
    {
        return format!("<redacted>{suffix}");
    }
    token.to_string()
}

fn maybe_redact(text: &str, redact: bool) -> String {
    if redact {
        redact_secrets(text)
    } else {
        text.to_string()
    }
}

// ── Export ──────────────────────────────────────────────────────────────────

pub fn export_json(session: &SessionExport, redact: bool) -> Result<String, String> {
    let mut copy = session.clone();
    if redact {
        for message in &mut copy.messages {
            message.content = redact_secrets(&message.content);
        }
    }
    serde_json::to_string_pretty(&copy).map_err(|e| format!("session export failed: {e}"))
}

pub fn export_markdown(session: &SessionExport, redact: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", session.title));
    out.push_str(&format!("- Session: `{}`\n", session.session_id));
    if let Some(model) = &session.model {
        out.push_str(&format!("- Model: `{model}`\n"));
    }
    if let Some(dir) = &session.working_dir {
        out.push_str(&format!("- Working directory: `{dir}`\n"));
    }
    if let Some(parent) = &session.forked_from {
        out.push_str(&format!(
            "- Forked from: `{parent}` at message {}\n",
            session.fork_point.unwrap_or(0)
        ));
    }
    out.push_str(&format!("- Messages: {}\n\n---\n", session.messages.len()));
    for message in &session.messages {
        let heading = match message.role.as_str() {
            "user" => "## User",
            "assistant" => "## Assistant",
            "system" => "## System",
            "tool" => "## Tool result",
            other => {
                out.push_str(&format!("\n## {}\n\n", capitalize(other)));
                out.push_str(&maybe_redact(&message.content, redact));
                out.push('\n');
                continue;
            }
        };
        out.push_str(&format!("\n{heading}\n\n"));
        out.push_str(&maybe_redact(&message.content, redact));
        out.push('\n');
        for call in &message.tool_calls {
            out.push_str(&format!(
                "\n> Tool call: `{}`\n",
                maybe_redact(call, redact)
            ));
        }
    }
    out
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Single-file share page: inline CSS, no scripts, no external requests.
pub fn export_share_html(session: &SessionExport, redact: bool) -> String {
    let mut body = String::new();
    for message in &session.messages {
        let class = match message.role.as_str() {
            "user" => "user",
            "assistant" => "assistant",
            _ => "other",
        };
        body.push_str(&format!(
            "<section class=\"msg {class}\"><h2>{}</h2><pre>{}</pre></section>\n",
            escape_html(&capitalize(&message.role)),
            escape_html(&maybe_redact(&message.content, redact)),
        ));
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>\
         body{{font-family:system-ui,sans-serif;max-width:52rem;margin:2rem auto;padding:0 1rem;\
         background:#111;color:#eee}}pre{{white-space:pre-wrap;word-wrap:break-word;\
         background:#1c1c1e;padding:1rem;border-radius:.5rem}}\
         .user h2{{color:#8ab4f8}}.assistant h2{{color:#81c995}}\
         footer{{color:#999;font-size:.85rem}}</style></head><body>\
         <h1>{title}</h1>{body}<footer>Exported from AlphaCode · session {id}</footer>\
         </body></html>\n",
        title = escape_html(&session.title),
        id = escape_html(&session.session_id),
    )
}

// ── Import ──────────────────────────────────────────────────────────────────

/// Import a JSON export (lossless) or a Markdown export (best-effort:
/// `## Role` headings delimit messages).
pub fn import_session(bytes: &[u8]) -> Result<SessionExport, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "session file is not UTF-8".to_string())?;
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        let session: SessionExport = serde_json::from_str(trimmed)
            .map_err(|e| format!("session JSON import failed: {e}"))?;
        if session.format_version > EXPORT_FORMAT_VERSION {
            return Err(format!(
                "session export format v{} is newer than this build supports (v{EXPORT_FORMAT_VERSION}); update AlphaCode",
                session.format_version
            ));
        }
        return Ok(session);
    }
    import_markdown(text)
}

fn import_markdown(text: &str) -> Result<SessionExport, String> {
    let mut title = "Imported session".to_string();
    let mut messages: Vec<ExportedMessage> = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("# ") {
            if messages.is_empty() && current.is_none() {
                title = heading.trim().to_string();
            }
            continue;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some((role, content)) = current.take() {
                messages.push(ExportedMessage {
                    role,
                    content: content.trim().to_string(),
                    tool_calls: Vec::new(),
                    timestamp_unix: None,
                });
            }
            let role = match heading.trim().to_ascii_lowercase().as_str() {
                "user" => "user",
                "assistant" => "assistant",
                "system" => "system",
                "tool result" | "tool" => "tool",
                other => other,
            }
            .to_string();
            current = Some((role, String::new()));
            continue;
        }
        if let Some((_, content)) = &mut current {
            content.push_str(line);
            content.push('\n');
        }
    }
    if let Some((role, content)) = current.take() {
        messages.push(ExportedMessage {
            role,
            content: content.trim().to_string(),
            tool_calls: Vec::new(),
            timestamp_unix: None,
        });
    }
    if messages.is_empty() {
        return Err(
            "no messages found; expected a JSON export or Markdown with \"## User\"/\"## Assistant\" headings"
                .to_string(),
        );
    }
    let mut session = SessionExport::new(format!("imported-{}", messages.len()), title);
    session.messages = messages;
    Ok(session)
}

// ── Fork / branch ───────────────────────────────────────────────────────────

/// Branch a session at `at_message` (exclusive): the fork carries the
/// history before that point plus lineage metadata, under a new id.
pub fn fork_session(
    session: &SessionExport,
    at_message: usize,
    new_session_id: impl Into<String>,
) -> Result<SessionExport, String> {
    if at_message > session.messages.len() {
        return Err(format!(
            "fork point {at_message} is past the end of the session ({} messages)",
            session.messages.len()
        ));
    }
    let mut fork = session.clone();
    fork.session_id = new_session_id.into();
    fork.title = format!("{} (fork)", session.title);
    fork.forked_from = Some(session.session_id.clone());
    fork.fork_point = Some(at_message);
    fork.messages.truncate(at_message);
    Ok(fork)
}

// ── Search ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: String,
    pub score: u32,
    /// Message index of the best match, when the body matched.
    pub message_index: Option<usize>,
    pub snippet: String,
}

/// Ranked search over sessions: title hits outrank body hits, earlier and
/// more frequent matches rank higher. Snippets center on the first match.
pub fn search_sessions(
    sessions: &[SessionExport],
    query: &str,
    limit: usize,
) -> Vec<SessionSearchHit> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let terms: Vec<&str> = needle.split_whitespace().collect();
    let mut hits: Vec<SessionSearchHit> = Vec::new();
    for session in sessions {
        let title_lower = session.title.to_ascii_lowercase();
        let mut score: u32 = 0;
        if terms.iter().all(|t| title_lower.contains(t)) {
            score += 100;
        }
        let mut best: Option<(usize, String)> = None;
        for (index, message) in session.messages.iter().enumerate() {
            let body = message.content.to_ascii_lowercase();
            let matched = terms.iter().filter(|t| body.contains(**t)).count();
            if matched > 0 {
                score += (matched as u32) * 10;
                if matched == terms.len() {
                    score += 25;
                }
                if best.is_none() {
                    best = Some((index, snippet(&message.content, &terms[0])));
                }
            }
        }
        if score > 0 {
            hits.push(SessionSearchHit {
                session_id: session.session_id.clone(),
                title: session.title.clone(),
                score,
                message_index: best.as_ref().map(|(i, _)| *i),
                snippet: best
                    .map(|(_, s)| s)
                    .unwrap_or_else(|| session.title.clone()),
            });
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    hits.truncate(limit);
    hits
}

fn snippet(content: &str, term: &str) -> String {
    let lower = content.to_ascii_lowercase();
    let Some(pos) = lower.find(term) else {
        return content.chars().take(120).collect();
    };
    let start = content[..pos]
        .char_indices()
        .rev()
        .nth(40)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let end = content[pos..]
        .char_indices()
        .nth(80)
        .map(|(i, _)| pos + i)
        .unwrap_or(content.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(content[start..end].trim());
    if end < content.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SessionExport {
        let mut session = SessionExport::new("s1", "Fix the parser");
        session.model = Some("acme/large".into());
        session.messages = vec![
            ExportedMessage {
                role: "user".into(),
                content: "the parser fails with api_key=supersecretvalue123".into(),
                tool_calls: vec![],
                timestamp_unix: None,
            },
            ExportedMessage {
                role: "assistant".into(),
                content: "Fixed the tokenizer overflow.".into(),
                tool_calls: vec!["edit src/parser.rs".into()],
                timestamp_unix: None,
            },
        ];
        session
    }

    #[test]
    fn markdown_export_redacts_and_imports_back() {
        let md = export_markdown(&sample(), true);
        assert!(md.contains("# Fix the parser"));
        assert!(!md.contains("supersecretvalue123"), "{md}");
        assert!(md.contains("<redacted>"));
        let imported = import_session(md.as_bytes()).unwrap();
        assert_eq!(imported.title, "Fix the parser");
        assert_eq!(imported.messages.len(), 2);
        assert_eq!(imported.messages[1].role, "assistant");
    }

    #[test]
    fn json_round_trip_is_lossless() {
        let json = export_json(&sample(), false).unwrap();
        let back = import_session(json.as_bytes()).unwrap();
        assert_eq!(back, sample());
    }

    #[test]
    fn share_html_is_self_contained_and_escaped() {
        let mut session = sample();
        session.messages[0].content = "<script>alert(1)</script>".into();
        let html = export_share_html(&session, true);
        assert!(!html.contains("<script>alert"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("http://") && !html.contains("https://"));
    }

    #[test]
    fn fork_records_lineage_and_truncates() {
        let fork = fork_session(&sample(), 1, "s2").unwrap();
        assert_eq!(fork.messages.len(), 1);
        assert_eq!(fork.forked_from.as_deref(), Some("s1"));
        assert_eq!(fork.fork_point, Some(1));
        assert!(fork_session(&sample(), 99, "s3").is_err());
    }

    #[test]
    fn search_ranks_title_over_body() {
        let mut other = SessionExport::new("s9", "Unrelated");
        other.messages = vec![ExportedMessage {
            role: "user".into(),
            content: "parser parser parser".into(),
            tool_calls: vec![],
            timestamp_unix: None,
        }];
        let hits = search_sessions(&[sample(), other], "parser", 10);
        assert_eq!(hits[0].session_id, "s1");
        assert!(hits[0].snippet.contains("parser"));
        assert!(search_sessions(&[sample()], "  ", 10).is_empty());
    }

    #[test]
    fn redaction_catches_token_shapes() {
        assert!(!redact_secrets("key sk-abcdefghijklmnopqrstuvwxyz0123456789").contains("sk-abc"));
        assert!(redact_secrets("normal words stay").contains("normal words stay"));
    }
}
