//! Persistent cross-session prompt history plus the Ctrl+R reverse search
//! overlay.
//!
//! Eligible submitted prompts are recorded to
//! `~/.alphacode/prompt-history.jsonl` (JSONL, one JSON-encoded string per
//! line, append-only with periodic compaction). Pasted payloads are excluded so
//! history never restores an incomplete display token or stores clipboard data.
//! Recording dedupes: resubmitting an existing prompt moves it to the most-recent
//! slot instead of storing a second copy. Up/Down prompt
//! recall (`input::handle_prompt_history_navigation`) walks the merged
//! history, so prompts from previous sessions are reachable after the current
//! session's own prompts. Ctrl+R (or Cmd+R) opens a fuzzy reverse search over
//! the same merged history.

use super::App;
use super::input::PASTE_PLACEHOLDER;
use crate::alphacode_tui::tui::core::{
    next_grapheme_boundary, prev_grapheme_boundary, snap_grapheme_caret,
};
use crossterm::event::{KeyCode, KeyModifiers};
use std::path::{Path, PathBuf};
use unicode_segmentation::UnicodeSegmentation;

/// Hard cap on persisted history entries (after dedupe, newest kept).
pub(crate) const MAX_PERSISTED_PROMPTS: usize = 1000;
/// Prompts longer than this are not recorded (giant pastes are not useful as
/// recallable history and bloat the file).
const MAX_RECORDED_PROMPT_LEN: usize = 10_000;
/// Compact (dedupe + cap + rewrite) the append-only file once it exceeds this
/// many lines.
const COMPACT_THRESHOLD_LINES: usize = MAX_PERSISTED_PROMPTS * 2;
/// Cap on search matches kept in the overlay state.
const MAX_SEARCH_MATCHES: usize = 50;

pub(super) struct PromptCompletionIndex {
    revision: (u64, usize),
    positions: Vec<usize>,
}

/// State for the Ctrl+R reverse history search overlay.
#[derive(Debug, Clone, Default)]
pub(crate) struct PromptHistorySearchState {
    /// Freeze the source list during preview so editing cannot reorder history.
    history: Option<Vec<String>>,
    /// Current filter text typed into the overlay.
    pub(crate) query: String,
    /// Byte position of the editing caret within `query`.
    pub(super) query_cursor: usize,
    /// Selected index into `matches` (0 = newest match).
    pub(crate) selected: usize,
    /// Matching prompts, newest first, refreshed on every query change.
    /// Empty until the user types a query (readline-style: no results are
    /// shown for an empty query).
    pub(crate) matches: Vec<String>,
    /// Input-line draft captured when the search opened, restored on cancel
    /// (Esc) or when the query stops matching anything.
    pub(crate) original_input: String,
    /// Cursor position matching `original_input`.
    pub(crate) original_cursor: usize,
    pub(super) original_pastes: super::input::PasteBuffer,
}

pub(super) fn contains_paste_placeholder(text: &str) -> bool {
    text.contains(PASTE_PLACEHOLDER)
        || text.contains("[Pasted Content +")
        || text.contains("[pasted content +")
}

pub(crate) fn history_file_path() -> Option<PathBuf> {
    crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join("prompt-history.jsonl"))
}

/// Load persisted prompts (oldest → newest), deduped keeping the most recent
/// occurrence, capped to [`MAX_PERSISTED_PROMPTS`].
pub(crate) fn load_from_path(path: &Path) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_history(&content)
}

fn parse_history(content: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut entries: Vec<_> = content
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<String>(line).ok())
        .filter(|entry| !entry.trim().is_empty() && seen.insert(entry.clone()))
        .take(MAX_PERSISTED_PROMPTS)
        .collect();
    entries.reverse();
    entries
}

/// Append one prompt to the history file, compacting when the append-only
/// file grows past [`COMPACT_THRESHOLD_LINES`]. Appends (rather than
/// rewriting) so concurrent alphacode processes do not clobber each other;
/// dedupe happens at load and compaction time.
pub(crate) fn append_to_path(path: &Path, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_RECORDED_PROMPT_LEN {
        return;
    }
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        crate::logging::warn(&format!(
            "prompt history: failed to create {}: {}",
            parent.display(),
            error
        ));
        return;
    }
    let Ok(line) = serde_json::to_string(trimmed) else {
        return;
    };
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        Ok(mut file) => {
            if let Err(error) = writeln!(file, "{}", line) {
                crate::logging::warn(&format!("prompt history: append failed: {}", error));
                return;
            }
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "prompt history: cannot open {}: {}",
                path.display(),
                error
            ));
            return;
        }
    }
    maybe_compact(path);
}

fn maybe_compact(path: &Path) {
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    if content.lines().nth(COMPACT_THRESHOLD_LINES).is_none() {
        return;
    }
    let entries = parse_history(&content);
    let mut out = String::new();
    for entry in &entries {
        if let Ok(line) = serde_json::to_string(entry) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    let tmp = path.with_extension("jsonl.tmp");
    if let Err(error) = std::fs::write(&tmp, out) {
        crate::logging::warn(&format!("prompt history: compact write failed: {}", error));
        return;
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        crate::logging::warn(&format!("prompt history: compact rename failed: {}", error));
    }
}

/// Collapse a prompt to a single display line for the search overlay.
fn single_line_preview(text: &str, query: &str) -> String {
    use crate::alphacode_tui_tool_display::truncate_tail_display;

    let line = text
        .split('\n')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ⏎ ");
    if line.chars().count() <= 160 {
        return line;
    }
    let anchor = query
        .split_whitespace()
        .next()
        .and_then(|term| crate::alphacode_fuzzy::fuzzy_match(term, &line))
        .and_then(|matched| matched.positions.first().copied())
        .and_then(|position| line.char_indices().nth(position).map(|(index, _)| index))
        .unwrap_or(0);
    let anchor = snap_grapheme_caret(&line, anchor);
    let start = line[..anchor]
        .grapheme_indices(true)
        .rev()
        .nth(7)
        .map_or(0, |(index, _)| index);
    if start == 0 {
        truncate_tail_display(&line, 160)
    } else {
        format!("…{}", truncate_tail_display(&line[start..], 159))
    }
}

impl PromptHistorySearchState {
    /// Move the caret without re-ranking results, and report actual edits.
    fn edit_query(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        let cursor = self.query_cursor;
        match code {
            KeyCode::Left => self.query_cursor = prev_grapheme_boundary(&self.query, cursor),
            KeyCode::Right => self.query_cursor = next_grapheme_boundary(&self.query, cursor),
            KeyCode::Home => self.query_cursor = 0,
            KeyCode::End => self.query_cursor = self.query.len(),
            KeyCode::Backspace | KeyCode::Delete => {
                let range = if code == KeyCode::Backspace {
                    prev_grapheme_boundary(&self.query, cursor)..cursor
                } else {
                    cursor..next_grapheme_boundary(&self.query, cursor)
                };
                if range.is_empty() {
                    return false;
                }
                let start = range.start;
                self.query.replace_range(range, "");
                self.query_cursor = snap_grapheme_caret(&self.query, start);
                return true;
            }
            _ => {
                if let Some(text) = super::input::text_input_for_key(code, modifiers) {
                    self.query.insert_str(cursor, &text);
                    self.query_cursor = snap_grapheme_caret(&self.query, cursor + text.len());
                    return true;
                }
            }
        }
        false
    }
}

impl App {
    /// Return the unique recent prompt extending the current single-line draft.
    /// This stays read-only and only scans history already in memory, so asking
    /// the renderer for a completion never causes disk I/O.
    fn current_input_history_completion(&self) -> Option<&str> {
        if self.cursor_pos != self.input.len()
            || self.input.starts_with('/')
            || self.input.starts_with('!')
            // Single-character searches use the byte-search fast path. The
            // array Pattern scans Unicode scalars across the entire draft.
            || self.input.contains('\n')
            || self.input.contains('\r')
            || self.input.graphemes(true).take(3).count() < 3
            || self.pending_login.is_some()
            || self.pending_account_input.is_some()
            || self.pending_ssh_remote_name.is_some()
        {
            return None;
        }

        let input = self.input.as_str();
        let persisted = self
            .persisted_prompt_history
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(String::as_str);
        // Reuse prompt positions while the transcript is stable. Tool output
        // and assistant messages do not need to be visited on each keypress.
        let mut index = self.prompt_completion_index.borrow_mut();
        let revision = (self.display_messages_version, self.display_messages.len());
        if index
            .as_ref()
            .is_none_or(|index| index.revision != revision)
        {
            *index = Some(PromptCompletionIndex {
                revision,
                positions: self
                    .display_messages
                    .iter()
                    .enumerate()
                    .filter_map(|(position, message)| (message.role == "user").then_some(position))
                    .collect(),
            });
        }
        let current_session = index
            .as_ref()
            .into_iter()
            .flat_map(|index| &index.positions)
            .map(|&position| self.display_messages[position].content.trim());

        let mut unique: Option<&str> = None;
        for prompt in persisted.chain(current_session) {
            if prompt == input
                || !prompt.starts_with(input)
                || prompt.contains('\n')
                || prompt.contains('\r')
                || contains_paste_placeholder(prompt)
                || prompt.starts_with('/')
                || prompt.starts_with('!')
            {
                continue;
            }
            match unique {
                Some(previous) if previous != prompt => return None,
                Some(_) => {}
                None => unique = Some(prompt),
            }
        }
        unique
    }

    /// Render the unseen tail of a unique prompt completion, bounded to the
    /// space left on the current wrapped composer row.
    pub(super) fn input_history_completion_suffix(&self, max_width: usize) -> Option<String> {
        if max_width == 0 {
            return None;
        }
        let prompt = self.current_input_history_completion()?;
        let suffix = prompt.strip_prefix(&self.input)?;
        let mut rendered = String::new();
        let mut width = 0;
        for grapheme in suffix.graphemes(true) {
            let grapheme_width = unicode_width::UnicodeWidthStr::width(grapheme);
            if width + grapheme_width > max_width {
                break;
            }
            rendered.push_str(grapheme);
            width += grapheme_width;
        }
        (!rendered.is_empty()).then_some(rendered)
    }

    /// Commit the unique completion to the real draft. The undo stack keeps
    /// acceptance reversible, just like other composer edits.
    pub(super) fn accept_input_history_completion(&mut self) -> bool {
        let Some(completion) = self.current_input_history_completion().map(str::to_owned) else {
            return false;
        };
        self.remember_input_undo_state();
        self.input = completion;
        self.pasted_contents.clear();
        self.clear_input_selection();
        self.cursor_pos = self.input.len();
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        true
    }

    /// Lazily load the persisted prompt history. Under `cfg(test)` the load is
    /// skipped (tests inject `persisted_prompt_history` directly) so unit tests
    /// sharing one `ALPHACODE_HOME` stay deterministic.
    fn ensure_persisted_prompt_history_loaded(&mut self) {
        if self.persisted_prompt_history.is_some() {
            return;
        }
        let loaded = if cfg!(test) {
            Vec::new()
        } else {
            history_file_path()
                .map(|path| load_from_path(&path))
                .unwrap_or_default()
        };
        self.persisted_prompt_history = Some(loaded);
    }

    /// Full recall history: persisted prompts from previous sessions (oldest
    /// first) followed by this session's visible prompts, deduped keeping the
    /// most recent occurrence so each prompt appears exactly once.
    pub(super) fn merged_prompt_history(&mut self) -> Vec<String> {
        self.ensure_persisted_prompt_history_loaded();
        let persisted = self.persisted_prompt_history.as_deref().unwrap_or_default();
        let current = self
            .display_messages
            .iter()
            .filter(|message| message.role == "user")
            .map(|message| message.content.trim());
        let mut seen = std::collections::HashSet::new();
        let mut combined: Vec<_> = current
            .rev()
            .chain(persisted.iter().rev().map(String::as_str))
            .filter(|p| !p.is_empty() && !contains_paste_placeholder(p) && seen.insert(*p))
            .map(str::to_owned)
            .collect();
        combined.reverse();
        combined
    }

    /// Record a submitted prompt into the persistent history. Only new
    /// content is stored: resubmitting an existing prompt moves it to the
    /// most-recent slot instead of adding a duplicate. No-op for empty/huge
    /// prompts, pasted content, and while a login/account/ssh input interception
    /// is pending (those inputs can contain secrets).
    pub(super) fn record_prompt_history(&mut self, text: &str) {
        if !self.pasted_contents.is_empty()
            || self.pending_login.is_some()
            || self.pending_account_input.is_some()
            || self.pending_ssh_remote_name.is_some()
        {
            return;
        }
        let trimmed = text.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_RECORDED_PROMPT_LEN
            || contains_paste_placeholder(trimmed)
        {
            return;
        }
        // Slash commands and input-line shell commands are not conversational
        // prompts; keep them out so Up-arrow recall semantics stay unchanged
        // (session recall only ever showed user display messages).
        if trimmed.starts_with('/') || trimmed.starts_with('!') {
            return;
        }
        self.ensure_persisted_prompt_history_loaded();
        let Some(history) = self.persisted_prompt_history.as_mut() else {
            return;
        };
        let already_most_recent = history.last().is_some_and(|last| last == trimmed);
        history.retain(|prompt| prompt != trimmed);
        history.push(trimmed.to_string());
        if history.len() > MAX_PERSISTED_PROMPTS {
            let overflow = history.len() - MAX_PERSISTED_PROMPTS;
            history.drain(..overflow);
        }
        // Disk writes are skipped in unit tests (shared ALPHACODE_HOME) and when
        // the prompt is already the newest entry (no state change to persist).
        if !already_most_recent
            && !cfg!(test)
            && let Some(path) = history_file_path()
        {
            append_to_path(&path, trimmed);
        }
    }

    /// Open the Ctrl+R reverse history search overlay. No matches are shown
    /// until the user types a query; the current input-line draft is saved so
    /// Esc can restore it after the live preview overwrites the input.
    pub(super) fn open_prompt_history_search(&mut self) {
        self.prompt_history_search = Some(PromptHistorySearchState {
            original_input: self.input.clone(),
            original_cursor: self.cursor_pos,
            original_pastes: self.pasted_contents.clone(),
            ..PromptHistorySearchState::default()
        });
    }

    fn refresh_prompt_history_search_matches(&mut self) {
        let history = self
            .prompt_history_search
            .as_ref()
            .is_some_and(|state| state.history.is_none() && !state.query.trim().is_empty())
            .then(|| self.merged_prompt_history());
        let Some(state) = self.prompt_history_search.as_mut() else {
            return;
        };
        if history.is_some() {
            state.history = history;
        }
        let query = state.query.trim();
        // Readline-style: an empty query matches nothing (the overlay only
        // shows results once the user starts typing).
        let matches: Vec<String> = if query.is_empty() {
            Vec::new()
        } else {
            let terms = query
                .split_whitespace()
                .nth(1)
                .map(|_| crate::alphacode_fuzzy::PreparedTokenQuery::new(query));
            let mut scored: Vec<_> = state
                .history
                .as_deref()
                .unwrap_or_default()
                .iter()
                .enumerate()
                .filter_map(|(recency, prompt)| {
                    // Phrase matches lead. Independent terms also let a file
                    // name and a remembered word find the same prompt in
                    // either order.
                    let ordered = crate::alphacode_fuzzy::fuzzy_score(query, prompt);
                    let score = ordered.or_else(|| terms.as_ref()?.score(prompt))?;
                    Some((ordered.is_some(), score, recency, prompt))
                })
                .collect();
            if scored.len() > MAX_SEARCH_MATCHES {
                scored.select_nth_unstable_by_key(MAX_SEARCH_MATCHES, |entry| {
                    std::cmp::Reverse((entry.0, entry.1, entry.2))
                });
                scored.truncate(MAX_SEARCH_MATCHES);
            }
            scored.sort_unstable_by_key(|entry| std::cmp::Reverse((entry.0, entry.1, entry.2)));
            scored
                .into_iter()
                .map(|(_, _, _, prompt)| prompt.clone())
                .collect()
        };
        state.selected = state.selected.min(matches.len().saturating_sub(1));
        state.matches = matches;
        self.apply_prompt_history_search_preview();
    }

    /// Live-preview the selected match in the input line (readline-style).
    /// Falls back to the saved draft when nothing matches.
    fn apply_prompt_history_search_preview(&mut self) {
        let Some(state) = self.prompt_history_search.as_ref() else {
            return;
        };
        match state.matches.get(state.selected) {
            Some(prompt) => {
                self.input = prompt.clone();
                self.pasted_contents.clear();
                self.cursor_pos = self.input.len();
            }
            None => {
                self.input = state.original_input.clone();
                self.pasted_contents = state.original_pastes.clone();
                self.cursor_pos = state.original_cursor;
            }
        }
    }

    /// Close the search overlay and restore the input-line draft that was
    /// active when it opened.
    fn cancel_prompt_history_search(&mut self) {
        if let Some(state) = self.prompt_history_search.take() {
            self.input = state.original_input;
            self.pasted_contents = state.original_pastes;
            self.cursor_pos = state.original_cursor;
        }
    }

    /// Handle a key event while the history search overlay is open.
    /// Consumes every key until the overlay closes (Enter/Esc).
    pub(super) fn handle_prompt_history_search_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) {
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc => {
                self.cancel_prompt_history_search();
            }
            KeyCode::Char('g') | KeyCode::Char('c') | KeyCode::Char('d') if ctrl => {
                self.cancel_prompt_history_search();
            }
            KeyCode::Enter => {
                let Some(state) = self.prompt_history_search.take() else {
                    return;
                };
                let selected = state.matches.into_iter().nth(state.selected);
                if let Some(prompt) = selected {
                    self.input = state.original_input;
                    self.pasted_contents = state.original_pastes;
                    self.cursor_pos = state.original_cursor;
                    self.remember_input_undo_state();
                    self.input = prompt;
                    self.pasted_contents.clear();
                    self.clear_input_selection();
                    self.cursor_pos = self.input.len();
                    self.reset_tab_completion();
                    self.sync_model_picker_preview_from_input();
                }
            }
            // Up (or Ctrl+R again, readline-style) steps to an older match.
            KeyCode::Up => self.step_prompt_history_search(1),
            KeyCode::Char('r') if ctrl => self.step_prompt_history_search(1),
            KeyCode::Down => self.step_prompt_history_search(-1),
            _ => {
                if let Some(state) = self.prompt_history_search.as_mut()
                    && state.edit_query(code, modifiers)
                {
                    state.selected = 0;
                    self.refresh_prompt_history_search_matches();
                }
            }
        }
    }

    fn step_prompt_history_search(&mut self, delta: i64) {
        let Some(state) = self.prompt_history_search.as_mut() else {
            return;
        };
        if state.matches.is_empty() {
            return;
        }
        let max = state.matches.len() as i64 - 1;
        state.selected = (state.selected as i64 + delta).clamp(0, max) as usize;
        self.apply_prompt_history_search_preview();
    }

    /// Render-friendly snapshot of the search overlay for the UI layer.
    pub(crate) fn prompt_history_search_view(
        &self,
    ) -> Option<crate::alphacode_tui::tui::PromptHistorySearchView> {
        let state = self.prompt_history_search.as_ref()?;
        Some(crate::alphacode_tui::tui::PromptHistorySearchView {
            query: state.query.clone(),
            matches: state
                .matches
                .iter()
                .map(|prompt| single_line_preview(prompt, state.query.trim()))
                .collect(),
            selected: state.selected,
        })
    }
}
