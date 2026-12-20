//! Rolling live-output tail for inline swarm workers.
//!
//! The coordinator's inline gallery/dock renders a small viewport of each
//! worker's recent activity. Streaming only the in-progress assistant text
//! had two failure modes:
//!
//! 1. Workers spend most wall-clock time inside tool calls, during which no
//!    text streams, so the viewport froze on stale prose for the duration.
//! 2. `text_content` resets on every API call, so the viewport blanked at
//!    each turn/continuation boundary.
//!
//! [`InlineTailBuffer`] fixes both: it keeps a rolling, capped buffer of
//! *committed* activity lines (finished text segments and tool markers) that
//! survives across turns, plus the current *live* streaming text segment.
//! Tool executions are interleaved as `⚙ name · summary` markers, updated in
//! place with a duration or error state on completion.

use std::collections::VecDeque;

/// Max committed lines retained (matches the gallery viewport budget).
const MAX_LINES: usize = 14;
/// Max total characters in the rendered tail (bus payload cap).
const MAX_CHARS: usize = 1400;
/// Max characters of a tool marker's input summary.
const MAX_SUMMARY_CHARS: usize = 60;

/// Rolling tail of a worker's recent activity: committed lines (text +
/// tool markers) plus the live in-progress assistant text.
#[derive(Debug, Default)]
pub(crate) struct InlineTailBuffer {
    /// Finished activity lines, oldest first, capped to [`MAX_LINES`].
    committed: VecDeque<String>,
    /// In-progress assistant text for the current stream (replaced wholesale
    /// on every delta, committed at message end, discarded on rollback).
    live: String,
    /// Character count for `live`, maintained on append so each stream delta
    /// does not rescan the whole visible tail.
    live_chars: usize,
    /// Whether the last committed line is an in-flight tool marker that
    /// [`Self::finish_tool`] should update in place.
    pending_tool_marker: bool,
}

impl InlineTailBuffer {
    /// Replace the live streaming text with the accumulated `text` so far.
    pub(crate) fn set_live(&mut self, text: &str) {
        self.live.clear();
        // Bound both copying and retained memory to the visible suffix.
        let suffix = visible_suffix(text);
        self.live.push_str(suffix);
        self.live_chars = suffix.chars().count();
    }

    /// Append a new stream delta while retaining only the visible suffix.
    /// This avoids rescanning the full accumulated response for each token.
    pub(crate) fn append_live(&mut self, delta: &str) {
        // A single provider chunk can be arbitrarily large; retain only its
        // bounded suffix without first copying the entire chunk into `live`.
        if delta.len() >= MAX_CHARS.saturating_mul(4) {
            self.live.clear();
            let suffix = visible_suffix(delta);
            self.live.push_str(suffix);
            self.live_chars = suffix.chars().count();
            return;
        }

        self.live.push_str(delta);
        self.live_chars = self.live_chars.saturating_add(delta.chars().count());
        let excess_chars = self.live_chars.saturating_sub(MAX_CHARS);
        if excess_chars > 0 {
            let boundary = self
                .live
                .char_indices()
                .nth(excess_chars)
                .map_or(self.live.len(), |(offset, _)| offset);
            self.live.drain(..boundary);
            self.live_chars = MAX_CHARS;
        }
    }

    /// Commit the live text into the rolling buffer (end of a message) and
    /// clear it. Empty/whitespace-only live text is discarded.
    pub(crate) fn commit_live(&mut self) {
        let mut live = std::mem::take(&mut self.live);
        self.live_chars = 0;
        for line in live.lines().filter(|l| !l.trim().is_empty()) {
            self.push_committed(line.to_string());
        }
        live.clear();
        self.live = live;
    }

    /// Discard the live text (mid-stream retry rollback replays from the top).
    pub(crate) fn clear_live(&mut self) {
        self.live.clear();
        self.live_chars = 0;
    }

    /// Record a tool execution starting. Any live text is committed first so
    /// ordering in the tail matches what actually happened.
    pub(crate) fn start_tool(&mut self, name: &str, input: &serde_json::Value) {
        self.commit_live();
        let summary = tool_marker_summary(name, input);
        let marker = if summary.is_empty() {
            format!("⚙ {name}")
        } else {
            format!("⚙ {name} · {summary}")
        };
        self.push_committed(marker);
        self.pending_tool_marker = true;
    }

    /// Record the in-flight tool finishing, updating its marker in place with
    /// a duration (and error flag). If the marker was already evicted by
    /// buffer pressure, this is a no-op.
    pub(crate) fn finish_tool(&mut self, elapsed_secs: f64, is_error: bool) {
        if !self.pending_tool_marker {
            return;
        }
        self.pending_tool_marker = false;
        if let Some(last) = self.committed.back_mut() {
            let status = if is_error { " ✗" } else { "" };
            last.push_str(&format!(" ({}){status}", humanize_secs(elapsed_secs)));
        }
    }

    /// Render the tail for the bus: committed lines then live lines, bounded
    /// to the last [`MAX_LINES`] lines / [`MAX_CHARS`] chars.
    pub(crate) fn render(&self) -> String {
        // Walk backwards so old lines never enter the outgoing allocation.
        let mut lines = [""; MAX_LINES];
        let mut count = 0;
        let mut bytes = 0;
        for line in self
            .live
            .lines()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .chain(self.committed.iter().rev().map(String::as_str))
            .take(MAX_LINES)
        {
            lines[count] = line;
            bytes += line.len();
            count += 1;
        }
        let mut tail = String::with_capacity(bytes + count.saturating_sub(1));
        for line in lines[..count].iter().rev() {
            if !tail.is_empty() {
                tail.push('\n');
            }
            tail.push_str(line);
        }
        let excess = tail.len() - visible_suffix(&tail).len();
        if excess > 0 {
            tail.drain(..excess);
        }
        tail
    }

    fn push_committed(&mut self, line: String) {
        // A new committed line supersedes any pending in-place marker update
        // ordering (finish_tool only touches the true last line).
        self.pending_tool_marker = false;
        self.committed.push_back(line);
        while self.committed.len() > MAX_LINES {
            self.committed.pop_front();
        }
    }
}

/// Compact one-line summary of a tool's input for the activity marker.
/// Prefers the model-provided `intent`, then well-known per-tool fields.
fn tool_marker_summary(name: &str, input: &serde_json::Value) -> String {
    let raw = crate::alphacode_message_types::ToolCall::intent_from_input(input)
        .or_else(|| {
            let field = match name {
                "bash" => "command",
                "read" | "write" => "file_path",
                "edit" | "multiedit" => "file_path",
                "alphagrep" | "websearch" => "query",
                "webfetch" => "url",
                "task" | "subagent" => "description",
                _ => return None,
            };
            input
                .get(field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > MAX_SUMMARY_CHARS {
        let mut out: String = flat.chars().take(MAX_SUMMARY_CHARS - 1).collect();
        out.push('…');
        out
    } else {
        flat
    }
}

/// "3s" / "2m10s" style duration for tool markers.
fn humanize_secs(secs: f64) -> String {
    if secs < 10.0 {
        format!("{secs:.1}s")
    } else if secs < 60.0 {
        format!("{}s", secs as u64)
    } else {
        let total = secs as u64;
        format!("{}m{}s", total / 60, total % 60)
    }
}

/// Use the same character budget for live and committed Unicode text.
fn visible_suffix(text: &str) -> &str {
    if text.len() <= MAX_CHARS {
        return text;
    }
    let start = text
        .char_indices()
        .rev()
        .nth(MAX_CHARS - 1)
        .map_or(0, |(offset, _)| offset);
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tail_is_bounded_on_unicode_boundaries() {
        let mut tail = InlineTailBuffer::default();
        let text = "\u{1f680}".repeat(MAX_CHARS * 100);
        tail.set_live(&text);
        assert_eq!(tail.live.chars().count(), MAX_CHARS);
        assert!(text.ends_with(&tail.live));
        tail.commit_live();
        assert_eq!(tail.render().chars().count(), MAX_CHARS);
        assert!(text.ends_with(&tail.render()));
    }

    #[test]
    fn chunked_live_tail_matches_whole_response_for_unicode() {
        let mut tail = InlineTailBuffer::default();
        let chunks = ["🚀".repeat(900), "é🙂".repeat(400), " tail".to_string()];
        let whole = chunks.concat();
        for chunk in &chunks {
            tail.append_live(chunk);
        }
        assert_eq!(tail.live, visible_suffix(&whole));

        let mut large = InlineTailBuffer::default();
        large.append_live(&"🚀".repeat(MAX_CHARS * 20));
        assert_eq!(large.live, visible_suffix(&"🚀".repeat(MAX_CHARS * 20)));
    }

    #[test]
    fn live_text_renders_and_survives_commit() {
        let mut tail = InlineTailBuffer::default();
        tail.set_live("thinking about the fix\nsecond line");
        assert_eq!(tail.render(), "thinking about the fix\nsecond line");
        tail.commit_live();
        // Next stream starts blank but the previous output is retained.
        tail.set_live("");
        assert_eq!(tail.render(), "thinking about the fix\nsecond line");
    }

    #[test]
    fn tool_markers_interleave_and_complete_in_place() {
        let mut tail = InlineTailBuffer::default();
        tail.set_live("Let me check the render pipeline.");
        tail.start_tool(
            "bash",
            &serde_json::json!({"command": "cargo build --profile selfdev"}),
        );
        let mid = tail.render();
        assert!(
            mid.contains("Let me check the render pipeline."),
            "live text must commit before the marker: {mid}"
        );
        assert!(
            mid.contains("⚙ bash · cargo build --profile selfdev"),
            "{mid}"
        );

        tail.finish_tool(47.2, false);
        assert!(tail.render().contains("(47s)"), "{}", tail.render());

        tail.start_tool("edit", &serde_json::json!({"file_path": "src/ui.rs"}));
        tail.finish_tool(0.3, true);
        let done = tail.render();
        assert!(done.contains("⚙ edit · src/ui.rs (0.3s) ✗"), "{done}");
    }

    #[test]
    fn marker_prefers_intent_over_raw_input() {
        let mut tail = InlineTailBuffer::default();
        tail.start_tool(
            "bash",
            &serde_json::json!({"command": "x", "intent": "run the ui tests"}),
        );
        assert!(tail.render().contains("⚙ bash · run the ui tests"));
    }

    #[test]
    fn rollback_discards_live_but_keeps_committed() {
        let mut tail = InlineTailBuffer::default();
        tail.start_tool("read", &serde_json::json!({"file_path": "a.rs"}));
        tail.finish_tool(0.1, false);
        tail.set_live("partial output that gets replayed");
        tail.clear_live();
        let out = tail.render();
        assert!(out.contains("⚙ read"), "{out}");
        assert!(!out.contains("partial output"), "{out}");
    }

    #[test]
    fn caps_lines_and_chars_and_summary_length() {
        let mut tail = InlineTailBuffer::default();
        for i in 0..40 {
            tail.set_live(&format!("line number {i}"));
            tail.commit_live();
        }
        let out = tail.render();
        assert!(out.lines().count() <= MAX_LINES);
        assert!(out.contains("line number 39"));
        assert!(!out.contains("line number 0\n"));

        let huge = "x".repeat(5000);
        tail.set_live(&huge);
        assert!(tail.render().len() <= MAX_CHARS);

        let mut tail = InlineTailBuffer::default();
        let long_cmd = "cargo test ".repeat(30);
        tail.start_tool("bash", &serde_json::json!({ "command": long_cmd }));
        let line = tail.render();
        assert!(line.chars().count() < 80, "summary must truncate: {line}");
        assert!(line.contains('…'), "{line}");
    }

    #[test]
    fn finish_without_pending_marker_is_noop() {
        let mut tail = InlineTailBuffer::default();
        tail.set_live("hello");
        tail.commit_live();
        tail.finish_tool(1.0, false);
        assert_eq!(tail.render(), "hello");
        // Committing new lines invalidates a pending marker: finish after
        // commit must not append a duration to unrelated text.
        let mut tail = InlineTailBuffer::default();
        tail.start_tool("bash", &serde_json::json!({"command": "ls"}));
        tail.set_live("output line");
        tail.commit_live();
        tail.finish_tool(2.0, false);
        let out = tail.render();
        assert!(!out.contains("output line (2.0s)"), "{out}");
    }
}
