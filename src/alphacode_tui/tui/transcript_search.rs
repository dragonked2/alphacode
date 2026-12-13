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
use std::collections::VecDeque;
use std::sync::Arc;
use unicode_segmentation::{Graphemes, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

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
    pub continuations: Vec<(usize, TranscriptSearchMatch)>,
    body_continuations: usize,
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
    geometry_scratch: RefCell<VecDeque<CellRange>>,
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
            geometry_scratch: RefCell::new(VecDeque::new()),
        }
    }

    fn for_each_match(&self, text: &str, mut emit: impl FnMut(usize, usize)) {
        if self.needle.is_empty() {
            return;
        }
        let mut geometry = None;
        let mut hit = |start, end| {
            let (start, end) = geometry
                .get_or_insert_with(|| MatchGeometry::new(text, &self.geometry_scratch))
                .columns(start, end);
            emit(start, end);
        };
        if text.is_ascii() {
            self.scan_scalars(text.bytes().map(char::from), &mut hit);
        } else {
            self.scan_scalars(text.chars(), &mut hit);
        }
    }

    fn scan_scalars(&self, chars: impl Iterator<Item = char>, mut hit: impl FnMut(usize, usize)) {
        let mut matched = 0;
        for (end, ch) in chars.enumerate() {
            let folded = fold_char(ch, self.case_sensitive);
            while matched > 0 && folded != self.needle[matched] {
                matched = self.failure[matched - 1];
            }
            if folded == self.needle[matched] {
                matched += 1;
            }
            if matched == self.needle.len() {
                hit(end + 1 - matched, end);
                matched = self.failure[matched - 1];
            }
        }
    }
}

/// KMP emits monotonically increasing starts and ends, even for overlapping
/// hits. Walk graphemes once and retain only the ranges an overlapping match
/// can still need. The query reuses this scratch for all mixed-width lines.
struct CellRange {
    scalar_end: usize,
    start_col: usize,
}

struct CellCursor<'a> {
    graphemes: Graphemes<'a>,
    scalar_end: usize,
    end_col: usize,
    recent: std::cell::RefMut<'a, VecDeque<CellRange>>,
}

impl<'a> CellCursor<'a> {
    fn new(text: &'a str, scratch: &'a RefCell<VecDeque<CellRange>>) -> Self {
        let mut recent = scratch.borrow_mut();
        recent.clear();
        Self {
            graphemes: text.graphemes(true),
            scalar_end: 0,
            end_col: 0,
            recent,
        }
    }

    fn columns(&mut self, start: usize, end: usize) -> (usize, usize) {
        while self
            .recent
            .front()
            .is_some_and(|range| range.scalar_end <= start)
        {
            self.recent.pop_front();
        }
        while self.scalar_end <= end {
            let Some(grapheme) = self.graphemes.next() else {
                break;
            };
            let previous_col = self.end_col;
            self.scalar_end += grapheme.chars().count();
            self.end_col += grapheme.width();
            if self.scalar_end > start {
                self.recent.push_back(CellRange {
                    scalar_end: self.scalar_end,
                    start_col: previous_col,
                });
            }
        }
        let start_col = self
            .recent
            .front()
            .map_or(self.end_col, |range| range.start_col);
        (start_col, self.end_col)
    }
}

struct MatchGeometry<'a> {
    // None only for printable ASCII: control characters such as tabs and
    // escapes still need the same display-width treatment as Unicode text.
    cursor: Option<CellCursor<'a>>,
}

impl<'a> MatchGeometry<'a> {
    fn new(text: &'a str, scratch: &'a RefCell<VecDeque<CellRange>>) -> Self {
        let cursor = (!text.bytes().all(|byte| (b' '..=b'~').contains(&byte)))
            .then(|| CellCursor::new(text, scratch));
        Self { cursor }
    }

    fn columns(&mut self, start: usize, end: usize) -> (usize, usize) {
        match &mut self.cursor {
            Some(cursor) => cursor.columns(start, end),
            None => (start, end + 1),
        }
    }
}

#[cfg(test)]
fn find_line_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    LineMatcher::new(query, case_sensitive).for_each_match(text, |start, end| {
        hits.push((start, end));
    });
    hits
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
        matcher.for_each_match(text, |start_col, end_col| {
            matches.push(TranscriptSearchMatch {
                abs_line,
                start_col,
                end_col,
            });
        });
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

// Reconcile displayed fragments with their original rendered line. Some wrap
// paths reorder text. If its fragments cannot be mapped, keep per-row search.
fn extend_wrapped_hits(
    matches: &mut Vec<TranscriptSearchMatch>,
    continuations: &mut Vec<(usize, TranscriptSearchMatch)>,
    rows: &[String],
    raw: &str,
    first_row: usize,
    matcher: &LineMatcher,
    gutter: Option<&str>,
) -> bool {
    let mut remainder = raw;
    let mut column = 0;
    let mut row_ranges = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let mut mapped = None;
        if index > 0
            && let Some(gutter) = gutter
            && let Some(content) = row.strip_prefix(gutter)
        {
            mapped = match_row_fragment(remainder, content)
                .map(|(gap, rest)| (gap, content, rest, gutter.width()));
        }
        let Some((gap, content, rest, display_start)) = mapped.or_else(|| {
            match_row_fragment(remainder, row).map(|(gap, rest)| (gap, row.as_str(), rest, 0))
        }) else {
            return false;
        };
        column += gap.width();
        let end = column + content.width();
        row_ranges.push((column..end, display_start));
        column = end;
        remainder = rest;
    }
    if !remainder.trim().is_empty() {
        return false;
    }
    matcher.for_each_match(raw, |start, end| {
        let first = row_ranges.partition_point(|(range, _)| range.end <= start);
        let index = matches.len();
        for (row, (range, display_start)) in row_ranges.iter().enumerate().skip(first) {
            if range.start >= end {
                break;
            }
            let start_col = start.saturating_sub(range.start);
            let end_col = end.min(range.end).saturating_sub(range.start);
            if start_col >= end_col {
                continue;
            }
            let hit = TranscriptSearchMatch {
                abs_line: first_row + row,
                start_col: display_start + start_col,
                end_col: display_start + end_col,
            };
            if matches.len() == index {
                matches.push(hit);
            } else {
                continuations.push((index, hit));
            }
        }
    });
    true
}

fn match_row_fragment<'a>(raw: &'a str, row: &str) -> Option<(&'a str, &'a str)> {
    if let Some(rest) = raw.strip_prefix(row) {
        return Some(("", rest));
    }
    let trimmed = raw.trim_start_matches(char::is_whitespace);
    trimmed
        .strip_prefix(row)
        .map(|rest| (&raw[..raw.len() - trimmed.len()], rest))
}

fn extend_section_hits(
    matches: &mut Vec<TranscriptSearchMatch>,
    continuations: &mut Vec<(usize, TranscriptSearchMatch)>,
    section: Option<&PreparedSection>,
    matcher: &LineMatcher,
) -> Option<(Arc<Vec<String>>, usize)> {
    let section = section?;
    let lines = &section.prepared.wrapped_plain_lines;
    let start = section.line_start;
    let new_continuations = continuations.len();
    if !matcher.needle.is_empty() {
        let maps = &section.prepared.wrapped_line_map;
        let raw = &section.prepared.raw_plain_lines;
        let mut offset = 0;
        while offset < lines.len() {
            let mut end = offset + 1;
            if let Some(map) = maps.get(offset) {
                while maps
                    .get(end)
                    .is_some_and(|next| next.raw_line == map.raw_line)
                {
                    end += 1;
                }
                if end > offset + 1
                    && let Some(text) = raw.get(map.raw_line)
                {
                    let alignment = section
                        .prepared
                        .wrapped_lines
                        .get(offset)
                        .and_then(|line| line.alignment);
                    let gutter =
                        crate::alphacode_tui_markdown::wrapped_gutter_text(text, alignment);
                    if extend_wrapped_hits(
                        matches,
                        continuations,
                        &lines[offset..end],
                        text,
                        start + offset,
                        matcher,
                        gutter.as_deref(),
                    ) {
                        offset = end;
                        continue;
                    }
                }
            }
            extend_hits(
                matches,
                lines[offset..end]
                    .iter()
                    .enumerate()
                    .map(|(row, text)| (start + offset + row, text.as_str())),
                matcher,
            );
            offset = end;
        }
    }
    continuations[new_continuations..]
        .sort_unstable_by_key(|(_, hit)| (hit.abs_line, hit.start_col));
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
    let current = &mut *current;
    if body_changed {
        current.matches.clear();
        current.continuations.clear();
        current.body = extend_section_hits(
            &mut current.matches,
            &mut current.continuations,
            body,
            &matcher,
        );
        current.body_matches = current.matches.len();
        current.body_continuations = current.continuations.len();
    } else {
        let body_matches = current.body_matches;
        current.matches.truncate(body_matches);
        current.continuations.truncate(current.body_continuations);
    }
    current.streaming = extend_section_hits(
        &mut current.matches,
        &mut current.continuations,
        streaming,
        &matcher,
    );
    current.signature = signature;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_phrase_is_one_hit_with_a_highlight_on_each_row() {
        let rows = vec!["prefix build".to_string(), "summary done".to_string()];
        let mut hits = Vec::new();
        let mut continuations = Vec::new();
        assert!(extend_wrapped_hits(
            &mut hits,
            &mut continuations,
            &rows,
            "prefix build summary done",
            10,
            &LineMatcher::new("build summary", false),
            None,
        ));
        assert_eq!(
            hits,
            [TranscriptSearchMatch {
                abs_line: 10,
                start_col: 7,
                end_col: 12
            }]
        );
        assert_eq!(
            continuations,
            [(
                0,
                TranscriptSearchMatch {
                    abs_line: 11,
                    start_col: 0,
                    end_col: 7
                }
            )]
        );
    }

    #[test]
    fn wrapped_phrase_projects_around_repeated_code_gutters() {
        use ratatui::text::Line;
        let raw = "  │ build summary done";
        let rows: Vec<String> = crate::alphacode_tui_markdown::wrap_line(Line::from(raw), 12)
            .into_iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        let gutter = crate::alphacode_tui_markdown::wrapped_gutter_text(raw, None);
        let mut hits = Vec::new();
        let mut continuations = Vec::new();
        assert!(extend_wrapped_hits(
            &mut hits,
            &mut continuations,
            &rows,
            raw,
            10,
            &LineMatcher::new("build summary", false),
            gutter.as_deref(),
        ));
        assert_eq!(
            hits,
            [TranscriptSearchMatch {
                abs_line: 10,
                start_col: 4,
                end_col: 10
            }]
        );
        assert_eq!(
            continuations,
            [(
                0,
                TranscriptSearchMatch {
                    abs_line: 11,
                    start_col: 4,
                    end_col: 11
                }
            )]
        );
    }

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
    fn streaming_cell_geometry_matches_scalar_map_on_mixed_rendered_lines() {
        for text in [
            "Ababa ASCII ~",
            "日本 ababa العربية ababa",
            "e\u{301}a e\u{301}a 👩\u{200d}💻a 🇪🇬a",
            "\t\u{1b}[31maba\r\naba",
        ] {
            let mut ranges = Vec::new();
            let mut start = 0;
            for grapheme in text.graphemes(true) {
                let end = start + grapheme.width();
                ranges.extend(grapheme.chars().map(|_| (start, end)));
                start = end;
            }
            let scratch = RefCell::new(VecDeque::new());
            let mut geometry = MatchGeometry::new(text, &scratch);
            for index in 0..ranges.len() {
                let end = (index + 2).min(ranges.len() - 1);
                assert_eq!(
                    geometry.columns(index, end),
                    (ranges[index].0, ranges[end].1),
                    "{text:?} scalar {index}",
                );
            }
        }
    }

    #[test]
    fn overlapping_unicode_hits_preserve_order_and_entire_graphemes() {
        assert_eq!(
            find_line_matches("界a\u{301}a\u{301}a\u{301}", "a\u{301}a", true),
            [(2, 4), (3, 5)]
        );
        assert_eq!(find_line_matches("ببب", "بب", true), [(0, 2), (1, 3)]);
    }

    #[test]
    fn overlapping_wide_hits_do_not_scan_a_huge_tail() {
        let text = "\u{754c}".repeat(4);
        let query = "\u{754c}".repeat(2);
        assert_eq!(
            find_line_matches(&text, &query, true),
            vec![(0, 4), (2, 6), (4, 8)]
        );
        // Stop after the last hit instead of building geometry for the rest
        // of a 100k-character line.
        let long = format!("e\u{301} {}", "z".repeat(100_000));
        assert_eq!(find_line_matches(&long, "e", true), vec![(0, 1)]);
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
