//! Shared TUI state and logic used across TUI runtime paths.
//!
//! This module contains the common display state, input handling,
//! and helper methods used by both local and remote TUI modes.
use super::DisplayMessage;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Find the smallest UTF-8 character boundary greater than or equal to `pos`
/// (clamped to the string length).
///
/// The companion to the crate's `floor_char_boundary`: use this when *starting*
/// a slice. A byte cursor that lands inside a multi-byte character would
/// otherwise panic when used as a slice start, so an out-of-range or mid
/// character offset rounds up to the next boundary instead. Offsets already on
/// a boundary are returned unchanged, so valid cursors are never moved.
pub fn ceil_char_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while pos < s.len() && !s.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

/// Find the byte offset of the previous extended grapheme boundary before
/// `pos`. This keeps editing operations atomic for combining marks, emoji
/// modifiers, and joined emoji sequences.
pub fn prev_grapheme_boundary(s: &str, pos: usize) -> usize {
    // Seek from the caret, not from byte zero. Providing the complete string
    // preserves context for regional indicators, Indic and ZWJ sequences.
    let pos = ceil_char_boundary(s, pos);
    match GraphemeCursor::new(pos, s.len(), true).prev_boundary(s, 0) {
        Ok(boundary) => boundary.unwrap_or(0),
        Err(_) => s
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .take_while(|index| *index < pos)
            .last()
            .unwrap_or(0),
    }
}

/// Find the byte offset of the next extended grapheme boundary after `pos`.
/// Returns `s.len()` if already at or past the end.
pub fn next_grapheme_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while !s.is_char_boundary(pos) {
        pos -= 1;
    }
    match GraphemeCursor::new(pos, s.len(), true).next_boundary(s, 0) {
        Ok(boundary) => boundary.unwrap_or(s.len()),
        Err(_) => s
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .find(|index| *index > pos)
            .unwrap_or(s.len()),
    }
}

/// Preserve a valid caret or move it past a grapheme joined by an edit.
pub(super) fn snap_grapheme_caret(text: &str, cursor: usize) -> usize {
    let cursor = ceil_char_boundary(text, cursor);
    if cursor == 0 {
        return 0;
    }
    next_grapheme_boundary(text, prev_grapheme_boundary(text, cursor))
}

/// Convert a byte offset in a string to a character index.
/// Needed when the renderer works in character space but `cursor_pos` is byte-based.
///
/// An offset inside a multi-byte character (which a byte-based cursor should
/// never produce, but corrupted input can) rounds up to the next character
/// boundary instead of panicking on a byte slice. The offset is clamped to
/// the string length.
#[cfg(test)]
pub fn byte_offset_to_char_index(s: &str, byte_offset: usize) -> usize {
    let byte_offset = byte_offset.min(s.len());
    s.char_indices()
        .take_while(|(start, _)| *start < byte_offset)
        .count()
}

/// Convert a byte offset to an extended grapheme-cluster index. An offset
/// inside a cluster maps to the index before that cluster.
pub fn byte_offset_to_grapheme_index(s: &str, byte_offset: usize) -> usize {
    let byte_offset = byte_offset.min(s.len());
    // Typing normally leaves the cursor at the end. ASCII bytes each form a
    // grapheme except for CRLF, which the Unicode fallback keeps together.
    if byte_offset == s.len() && s.is_ascii() && !s.as_bytes().contains(&b'\r') {
        return byte_offset;
    }
    s.grapheme_indices(true)
        .take_while(|(start, grapheme)| *start + grapheme.len() <= byte_offset)
        .count()
}

/// Convert an extended grapheme-cluster index to a byte offset. Returns
/// `s.len()` when the requested index is at or beyond the end.
pub fn grapheme_index_to_byte_offset(s: &str, grapheme_index: usize) -> usize {
    if grapheme_index == 0 {
        return 0;
    }

    s.grapheme_indices(true)
        .nth(grapheme_index)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}

// ========== DisplayMessage Helpers ==========

pub(crate) trait DisplayMessageRoleExt {
    /// Return the role that should be used for rendering.
    ///
    /// Background-task notifications are persisted/injected through a few older
    /// paths that can lose the dedicated `background_task` display role and come
    /// back as plain `user`/`system` markdown. Detect the canonical notification
    /// shape so those messages still render as the rounded background-task card.
    fn effective_role(&self) -> &str;
}

impl DisplayMessageRoleExt for DisplayMessage {
    fn effective_role(&self) -> &str {
        if self.role != "background_task"
            && self.role != "tool"
            && is_background_task_notification_content(&self.content)
        {
            "background_task"
        } else {
            self.role.as_str()
        }
    }
}

fn is_background_task_notification_content(content: &str) -> bool {
    crate::message::parse_background_task_notification_markdown(content).is_some()
        || crate::message::parse_background_task_progress_notification_markdown(content).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_tui_messages::DisplayMessage;

    #[test]
    fn test_display_message_helpers() {
        let msg = DisplayMessage::error("something went wrong");
        assert_eq!(msg.role, "error");
        assert_eq!(msg.content, "something went wrong");

        let msg = DisplayMessage::user("hello").with_title("greeting");
        assert_eq!(msg.role, "user");
        assert_eq!(msg.title, Some("greeting".to_string()));
    }

    #[test]
    fn test_byte_offset_to_char_index() {
        assert_eq!(byte_offset_to_char_index("hello", 0), 0);
        assert_eq!(byte_offset_to_char_index("hello", 3), 3);
        assert_eq!(byte_offset_to_char_index("hello", 5), 5);

        // A three-byte-per-char script (Hangul syllables, written as escapes
        // so this file stays plain ASCII). ASCII alone cannot distinguish a
        // byte offset from a char index — they are identical for ASCII.
        const WIDE: &str = "\u{d55c}\u{ae00}";
        assert_eq!(byte_offset_to_char_index(WIDE, 0), 0);
        assert_eq!(byte_offset_to_char_index(WIDE, 3), 1);
        assert_eq!(byte_offset_to_char_index(WIDE, 6), 2);

        // Mixed
        let mixed = format!("a{WIDE}b");
        assert_eq!(byte_offset_to_char_index(&mixed, 0), 0);
        assert_eq!(byte_offset_to_char_index(&mixed, 1), 1);
        assert_eq!(byte_offset_to_char_index(&mixed, 4), 2);
        assert_eq!(byte_offset_to_char_index(&mixed, 5), 3);
    }

    #[test]
    fn grapheme_boundary_helpers_keep_clusters_atomic() {
        let s = "\u{d55c}\u{ae00}test";
        // The first glyph is bytes 0..3, the second 3..6, "test" 6..10.
        assert_eq!(prev_grapheme_boundary(s, 3), 0);
        assert_eq!(prev_grapheme_boundary(s, 6), 3);
        assert_eq!(prev_grapheme_boundary(s, 7), 6);
        assert_eq!(prev_grapheme_boundary(s, 0), 0);

        assert_eq!(next_grapheme_boundary(s, 0), 3);
        assert_eq!(next_grapheme_boundary(s, 3), 6);
        assert_eq!(next_grapheme_boundary(s, 6), 7);
        assert_eq!(next_grapheme_boundary(s, 9), 10);
    }

    #[test]
    fn grapheme_boundaries_keep_combining_and_zwj_sequences_atomic() {
        let text = "a👨‍👩‍👧‍👦e\u{301}z";
        let family_start = "a".len();
        let combining_start = family_start + "👨‍👩‍👧‍👦".len();
        let z_start = combining_start + "e\u{301}".len();

        assert_eq!(prev_grapheme_boundary(text, text.len()), z_start);
        assert_eq!(prev_grapheme_boundary(text, z_start), combining_start);
        assert_eq!(prev_grapheme_boundary(text, combining_start), family_start);
        assert_eq!(next_grapheme_boundary(text, family_start), combining_start);
        assert_eq!(next_grapheme_boundary(text, combining_start), z_start);
        assert_eq!(next_grapheme_boundary(text, z_start), text.len());

        // Even a stale byte position inside a cluster resolves to its outer edge.
        assert_eq!(prev_grapheme_boundary(text, family_start + 5), family_start);
        assert_eq!(
            next_grapheme_boundary(text, family_start + 5),
            combining_start
        );
    }

    #[test]
    fn grapheme_index_conversions_round_trip_cluster_boundaries() {
        let text = "a👩🏽‍💻e\u{301}";
        let offsets: Vec<usize> = std::iter::once(0)
            .chain(
                text.grapheme_indices(true)
                    .map(|(start, grapheme)| start + grapheme.len()),
            )
            .collect();

        for (index, offset) in offsets.iter().copied().enumerate() {
            assert_eq!(byte_offset_to_grapheme_index(text, offset), index);
            assert_eq!(grapheme_index_to_byte_offset(text, index), offset);
        }
    }

    #[test]
    fn cursor_index_matches_unicode_segmentation_for_ascii_and_crlf() {
        for text in [
            "",
            "ordinary draft\nline",
            "a\r\nb",
            "a\rb",
            "e\u{301}",
            "🙂a",
        ] {
            for offset in 0..=text.len() + 1 {
                let expected = text
                    .grapheme_indices(true)
                    .take_while(|(start, grapheme)| {
                        start + grapheme.len() <= offset.min(text.len())
                    })
                    .count();
                assert_eq!(byte_offset_to_grapheme_index(text, offset), expected);
            }
        }
    }

    #[test]
    fn seeking_grapheme_boundaries_matches_forward_segmentation_at_every_byte() {
        for text in [
            "",
            "plain ascii\r\nnext",
            "a\u{754c}e\u{301}z",
            "\u{600}a\u{600}b",
            "a👨‍👩‍👧‍👦👩🏽‍💻z",
            "🇦🇧🇨🇩🇪🇫🇬",
            "\u{915}\u{94d}\u{915}\u{94d}\u{937}",
            "\u{1100}\u{1161}\u{11a8}x",
            "a\u{301}\u{308}\u{200d}z",
        ] {
            for pos in 0..=text.len() + 2 {
                let clamped = pos.min(text.len());
                let expected_prev = text
                    .grapheme_indices(true)
                    .take_while(|(start, _)| *start < clamped)
                    .map(|(start, _)| start)
                    .last()
                    .unwrap_or(0);
                let expected_next = text
                    .grapheme_indices(true)
                    .find_map(|(start, cluster)| {
                        (start + cluster.len() > clamped).then_some(start + cluster.len())
                    })
                    .unwrap_or(text.len());
                assert_eq!(
                    prev_grapheme_boundary(text, pos),
                    expected_prev,
                    "previous {text:?} at {pos}"
                );
                assert_eq!(
                    next_grapheme_boundary(text, pos),
                    expected_next,
                    "next {text:?} at {pos}"
                );
            }
        }
    }

    #[test]
    fn byte_offset_inside_grapheme_maps_before_it() {
        let text = "a👩‍💻z";
        let inside_emoji = "a👩".len();
        assert_eq!(byte_offset_to_grapheme_index(text, inside_emoji), 1);
        assert_eq!(grapheme_index_to_byte_offset(text, 2), "a👩‍💻".len());
    }
}
