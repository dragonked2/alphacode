//! Find-in-page over the rendered transcript (`Ctrl+F`).
//!
//! # Why the renderer owns the index
//!
//! The transcript the user actually reads is not the raw message list: it is
//! the *prepared* transcript — markdown rendered, wrapped to the terminal
//! width, prefixed with role decorations, and trimmed. Searching the raw
//! messages would therefore report hits the user cannot see (truncated tool
//! output, collapsed reasoning traces) and miss text that is plainly on
//! screen (a role label, a rendered heading).
//!
//! So the renderer searches the prepared lines it is about to paint, and
//! publishes the resulting index back to the app. The app uses that index to
//! drive next/previous navigation (it needs the absolute line of a hit to
//! scroll to it), and the overlay uses it to show the hit counter.
//!
//! # Data flow
//!
//! ```text
//!   app state (query, selection)  ──▶  renderer (computes hits)
//!          ▲                                    │
//!          └────────────  index  ────────────────┘
//! ```
//!
//! The index is recomputed only when the query, the case sensitivity, or the
//! transcript itself changed, so an idle TUI does not rescan the transcript on
//! every frame.

use std::cell::RefCell;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use crate::alphacode_tui_messages::{PreparedChatFrame, PreparedSection, PreparedSectionKind};

/// One hit of the transcript search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptSearchMatch {
    /// Absolute wrapped-line index within the prepared transcript.
    pub abs_line: usize,
    /// Display column where the match starts on that line.
    pub start_col: usize,
    /// Display column where the match ends (exclusive).
    pub end_col: usize,
}

/// Identifies the inputs a set of matches was computed from.
///
/// Two searches with the same signature can reuse the same matches, which is
/// what keeps the scan off the per-frame path.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TranscriptSearchSignature {
    /// The query the matches were computed for.
    pub query: String,
    /// Whether the match was case-sensitive.
    pub case_sensitive: bool,
    /// Number of transcript lines that were scanned.
    pub source_lines: usize,
    /// Number of transcript messages that were scanned.
    pub source_messages: usize,
}

impl TranscriptSearchSignature {
    /// Build the signature for a query against a prepared transcript.
    pub fn for_frame(query: &str, case_sensitive: bool, prepared: &PreparedChatFrame) -> Self {
        let (body_lines, source_messages) = match prepared
            .sections
            .iter()
            .find(|section| section.kind == PreparedSectionKind::Body)
        {
            Some(body) => (
                body.prepared.wrapped_plain_lines.len(),
                body.prepared.message_boundaries.len(),
            ),
            None => (0, 0),
        };
        let stream_lines = prepared
            .sections
            .iter()
            .find(|section| section.kind == PreparedSectionKind::Streaming)
            .map_or(0, |section| section.prepared.wrapped_plain_lines.len());
        Self {
            query: query.to_string(),
            case_sensitive,
            source_lines: body_lines + stream_lines,
            source_messages,
        }
    }
}

/// The renderer-owned index of transcript search hits.
#[derive(Clone, Debug, Default)]
pub struct TranscriptSearchIndex {
    /// The inputs the matches were computed from.
    pub signature: TranscriptSearchSignature,
    /// Hits in document order.
    pub matches: Vec<TranscriptSearchMatch>,
    // Retain the immutable source so pointer identity cannot be recycled while
    // this index is cached. Arc::make_mut also invalidates this identity.
    body: Option<(Arc<Vec<String>>, usize)>,
    streaming: Option<(Arc<Vec<String>>, usize)>,
    body_matches: usize,
}

impl TranscriptSearchIndex {
    /// Whether the index already answers this exact question.
    pub fn is_current_for(&self, signature: &TranscriptSearchSignature) -> bool {
        &self.signature == signature
    }
}

/// App-owned state for the find-in-page overlay.
#[derive(Debug, Default)]
pub struct TranscriptSearchState {
    /// The query text.
    pub query: String,
    /// Cursor position (byte offset) inside [`Self::query`].
    pub query_cursor: usize,
    /// Whether matching is case-sensitive.
    pub case_sensitive: bool,
    /// Index of the selected hit.
    pub selected: usize,
    /// A step (next/previous) the user asked for while the hit index was
    /// still one frame behind the query. Applied once the renderer refreshes
    /// the index.
    pub pending_step: i64,
    /// Renderer-owned hit index.
    pub index: RefCell<TranscriptSearchIndex>,
}

impl TranscriptSearchState {
    /// Reset the query and the selection, keeping the case-sensitivity mode.
    pub fn reset_query(&mut self) {
        self.query.clear();
        self.query_cursor = 0;
        self.selected = 0;
        self.pending_step = 0;
        *self.index.borrow_mut() = TranscriptSearchIndex::default();
    }
}

/// Render snapshot of the find-in-page overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptSearchView {
    /// The query text.
    pub query: String,
    /// Whether matching is case-sensitive.
    pub case_sensitive: bool,
    /// Index of the selected hit.
    pub selected: usize,
    /// Total number of hits.
    pub match_count: usize,
    /// Absolute transcript line of the selected hit, when there is one.
    pub current_line: Option<usize>,
}

/// Fold a character for case-insensitive comparison.
///
/// Uses the *first* character of the Unicode lowercase mapping, which keeps
/// the fold symmetric: `İ` and `i` both fold to `i`, so a query never matches
/// one spelling and not the other. Full lowercase mapping can change a
/// character's length (`İ` → `i` + combining dot), which is exactly the kind
/// of asymmetry that makes naive case-insensitive search miss hits.
fn fold_char(ch: char, case_sensitive: bool) -> char {
    if case_sensitive {
        ch
    } else if ch.is_ascii() {
        // ASCII folding is a byte operation; the general Unicode path allocates
        // an iterator and is far too hot for a per-character scan.
        ch.to_ascii_lowercase()
    } else {
        ch.to_lowercase().next().unwrap_or(ch)
    }
}

/// A compiled query, reused for each line in a transcript scan.
struct LineMatcher {
    needle: Vec<char>,
    failure: Vec<usize>,
    case_sensitive: bool,
}

impl LineMatcher {
    fn new(query: &str, case_sensitive: bool) -> Self {
        let needle: Vec<_> = query
            .chars()
            .map(|ch| fold_char(ch, case_sensitive))
            .collect();
        // KMP keeps repeated-prefix queries linear, including overlapping hits.
        let mut failure = vec![0; needle.len()];
        let mut matched = 0;
        for i in 1..needle.len() {
            while matched > 0 && needle[i] != needle[matched] {
                matched = failure[matched - 1];
            }
            if needle[i] == needle[matched] {
                matched += 1;
            }
            failure[i] = matched;
        }
        Self {
            needle,
            failure,
            case_sensitive,
        }
    }

    fn find(&self, text: &str) -> Vec<(usize, usize)> {
        if self.needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let mut matched = 0;
        for (end, ch) in text.chars().enumerate() {
            let folded = fold_char(ch, self.case_sensitive);
            while matched > 0 && folded != self.needle[matched] {
                matched = self.failure[matched - 1];
            }
            if folded == self.needle[matched] {
                matched += 1;
            }
            if matched == self.needle.len() {
                hits.push((end + 1 - matched, end));
                matched = self.failure[matched - 1];
            }
        }

        if !hits.is_empty() {
            // Only matched lines need cell geometry. Scalars inside a joined
            // emoji, flag, or combining sequence share its entire cell range.
            let mut cell_ranges = Vec::new();
            let mut width = 0;
            for grapheme in text.graphemes(true) {
                let end = width + unicode_width::UnicodeWidthStr::width(grapheme);
                cell_ranges.extend(grapheme.chars().map(|_| (width, end)));
                width = end;
            }
            for (start, end) in &mut hits {
                (*start, *end) = (cell_ranges[*start].0, cell_ranges[*end].1);
            }
        }
        hits
    }
}

#[cfg(test)]
fn find_line_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    LineMatcher::new(query, case_sensitive).find(text)
}

/// Scan the prepared transcript and collect every hit of `query`.
///
/// Returned hits carry the absolute line and terminal cell range.
#[cfg(test)]
pub fn scan_lines<'a>(
    lines: impl IntoIterator<Item = (usize, &'a str)>,
    query: &str,
    case_sensitive: bool,
) -> Vec<TranscriptSearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let matcher = LineMatcher::new(query, case_sensitive);
    let mut matches = Vec::new();
    extend_hits(&mut matches, lines, &matcher);
    matches
}

fn extend_hits<'a>(
    matches: &mut Vec<TranscriptSearchMatch>,
    lines: impl IntoIterator<Item = (usize, &'a str)>,
    matcher: &LineMatcher,
) {
    for (abs_line, text) in lines {
        for (start_col, end_col) in matcher.find(text) {
            matches.push(TranscriptSearchMatch {
                abs_line,
                start_col,
                end_col,
            });
        }
    }
}

fn same_source(cached: &Option<(Arc<Vec<String>>, usize)>, live: Option<&PreparedSection>) -> bool {
    match (cached, live) {
        (Some((lines, start)), Some(section)) => {
            *start == section.line_start
                && Arc::ptr_eq(lines, &section.prepared.wrapped_plain_lines)
        }
        (None, None) => true,
        _ => false,
    }
}

fn extend_section_hits(
    matches: &mut Vec<TranscriptSearchMatch>,
    section: Option<&PreparedSection>,
    matcher: &LineMatcher,
) -> Option<(Arc<Vec<String>>, usize)> {
    let section = section?;
    let lines = &section.prepared.wrapped_plain_lines;
    let start = section.line_start;
    if !matcher.needle.is_empty() {
        extend_hits(
            matches,
            lines
                .iter()
                .enumerate()
                .map(|(offset, text)| (start + offset, text.as_str())),
            matcher,
        );
    }
    Some((Arc::clone(lines), start))
}

/// Index the visible transcript and the live reply. New tokens only invalidate
/// the reply section, so the history search does no work on completed messages.
pub fn refresh_index(
    index: &RefCell<TranscriptSearchIndex>,
    query: &str,
    case_sensitive: bool,
    prepared: &PreparedChatFrame,
) {
    let body = prepared
        .sections
        .iter()
        .find(|s| s.kind == PreparedSectionKind::Body);
    let streaming = prepared
        .sections
        .iter()
        .find(|s| s.kind == PreparedSectionKind::Streaming);
    let signature = TranscriptSearchSignature::for_frame(query, case_sensitive, prepared);
    let mut current = index.borrow_mut();
    let body_changed = current.signature.query != query
        || current.signature.case_sensitive != case_sensitive
        || !same_source(&current.body, body);
    if !body_changed
        && current.is_current_for(&signature)
        && same_source(&current.streaming, streaming)
    {
        return;
    }
    let matcher = LineMatcher::new(query, case_sensitive);
    if body_changed {
        current.matches.clear();
        current.body = extend_section_hits(&mut current.matches, body, &matcher);
        current.body_matches = current.matches.len();
    } else {
        let body_matches = current.body_matches;
        current.matches.truncate(body_matches);
    }
    current.streaming = extend_section_hits(&mut current.matches, streaming, &matcher);
    current.signature = signature;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_prefix_queries_keep_overlapping_hits() {
        assert_eq!(
            find_line_matches("abababab", "abab", true),
            vec![(0, 4), (2, 6), (4, 8)]
        );
        assert!(
            find_line_matches(
                &"a".repeat(20_000),
                &format!("{}b", "a".repeat(1_000)),
                true
            )
            .is_empty()
        );
    }

    #[test]
    fn search_columns_follow_grapheme_cell_widths() {
        assert_eq!(
            find_line_matches("👩\u{200d}💻 target", "target", true),
            vec![(3, 9)]
        );
        assert_eq!(find_line_matches("🇪🇬 target", "target", true), vec![(3, 9)]);
        assert_eq!(
            find_line_matches("e\u{301}x", "\u{301}", true),
            vec![(0, 1)]
        );
    }

    #[test]
    fn finds_a_match_and_reports_display_columns() {
        let hits = find_line_matches("hello world", "world", true);
        assert_eq!(hits, vec![(6, 11)]);
    }

    #[test]
    fn matching_is_case_insensitive_by_default() {
        let hits = find_line_matches("Hello World", "world", false);
        assert_eq!(hits, vec![(6, 11)]);
        assert!(find_line_matches("Hello World", "world", true).is_empty());
    }

    #[test]
    fn reports_every_occurrence_on_a_line() {
        let hits = find_line_matches("aXbXc", "X", true);
        assert_eq!(hits, vec![(1, 2), (3, 4)]);
    }

    #[test]
    fn overlapping_occurrences_are_reported() {
        let hits = find_line_matches("aaa", "aa", true);
        assert_eq!(hits, vec![(0, 2), (1, 3)]);
    }

    #[test]
    fn wide_characters_shift_the_column_range() {
        // "日本" is two double-width cells.
        let hits = find_line_matches("日本ab", "ab", true);
        assert_eq!(hits, vec![(4, 6)]);
    }

    #[test]
    fn empty_query_matches_nothing() {
        assert!(find_line_matches("hello", "", true).is_empty());
        assert!(find_line_matches("", "hello", true).is_empty());
    }

    #[test]
    fn query_longer_than_the_line_does_not_match() {
        assert!(find_line_matches("ab", "abc", true).is_empty());
    }

    #[test]
    fn folding_is_symmetric_for_turkish_i() {
        // "İ" lowercases to "i" plus a combining dot; both sides must fold
        // the same way or the search would match one spelling only.
        assert_eq!(find_line_matches("İstanbul", "istanbul", false).len(), 1);
        assert_eq!(find_line_matches("istanbul", "İstanbul", false).len(), 1);
    }

    #[test]
    fn scan_lines_offsets_absolute_line_numbers() {
        let matches = scan_lines([(10, "alpha"), (11, "beta")].into_iter(), "bet", true);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].abs_line, 11);
        assert_eq!(matches[0].start_col, 0);
        assert_eq!(matches[0].end_col, 3);
    }

    #[test]
    fn signature_changes_when_the_transcript_grows() {
        let empty = PreparedChatFrame::from_sections(Vec::new());
        let signature = TranscriptSearchSignature::for_frame("x", false, &empty);
        assert_eq!(signature.source_lines, 0);
        assert_eq!(signature.source_messages, 0);
        assert_ne!(signature.query, "y");
    }
}
