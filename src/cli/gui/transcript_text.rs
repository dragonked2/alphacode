use crate::message::strip_ansi_escape_sequences;

fn clean_display_text(text: &str) -> String {
    let mut clean = strip_ansi_escape_sequences(text);
    clean.retain(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'));
    clean
}

pub(super) fn display_text(text: &str, max_bytes: usize) -> String {
    let mut clean = clean_display_text(text);
    clean.truncate(clean.floor_char_boundary(max_bytes));
    clean
}

pub(super) fn display_text_tail(text: &str, max_bytes: usize) -> String {
    let mut clean = clean_display_text(text);
    trim_to_tail(&mut clean, max_bytes);
    clean
}

pub(super) fn display_text_tail_joined(first: &str, second: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut raw = String::with_capacity(max_bytes.min(first.len().saturating_add(second.len())));
    if second.len() >= max_bytes {
        let start = second.ceil_char_boundary(second.len() - max_bytes);
        raw.push_str(&second[start..]);
    } else {
        let first_budget = max_bytes - second.len();
        let start = first.ceil_char_boundary(first.len().saturating_sub(first_budget));
        raw.push_str(&first[start..]);
        raw.push_str(second);
    }
    clean_display_text(&raw)
}

pub(super) fn append_bounded(buf: &mut String, text: &str, max_bytes: usize) {
    // Drop the discarded prefix before copying. A multi-megabyte paste
    // must not permanently grow a small transcript preview's allocation.
    if text.len() >= max_bytes {
        let start = text.ceil_char_boundary(text.len() - max_bytes);
        buf.clear();
        buf.push_str(&text[start..]);
    } else {
        trim_to_tail(buf, max_bytes - text.len());
        buf.push_str(text);
    }
}

/// Append to a live reply while trimming in batches. The caller presents and
/// commits only the final `max_bytes` tail, so retaining a small extra window
/// avoids shifting the full capped buffer once per streamed token.
pub(super) fn append_bounded_amortized(
    buf: &mut String,
    text: &str,
    max_bytes: usize,
    trim_slack: usize,
) {
    let capacity = max_bytes.saturating_add(trim_slack);
    if text.len() >= capacity {
        let start = text.ceil_char_boundary(text.len() - capacity);
        buf.clear();
        buf.push_str(&text[start..]);
    } else {
        let target = capacity - text.len();
        if buf.len() > target {
            trim_to_tail(buf, target.saturating_sub(trim_slack));
        }
        buf.push_str(text);
    }
}

fn trim_to_tail(text: &mut String, max_bytes: usize) {
    if text.len() > max_bytes {
        let start = text.ceil_char_boundary(text.len() - max_bytes);
        text.drain(..start);
    }
}

#[cfg(test)]
mod tests {
    use super::{append_bounded, display_text, display_text_tail};

    #[test]
    fn transcript_previews_limit_bytes_without_splitting_utf8() {
        let text = "\x1b[31m界🦀\x1b[0m\u{7}a";
        assert_eq!(display_text(text, 6), "界");
        assert_eq!(display_text_tail(text, 5), "🦀a");
        assert_eq!(display_text_tail(text, 4), "a");
        assert_eq!(display_text_tail(text, 0), "");

        let mut buffer = String::from("界");
        append_bounded(&mut buffer, "🦀a", 6);
        assert_eq!(buffer, "🦀a");

        for limit in 0..=12 {
            for suffix in ["", "a", "界🦀", "🦀abcdef界"] {
                let mut preview = String::from("a界b🦀");
                let full = format!("{preview}{suffix}");
                append_bounded(&mut preview, suffix, limit);
                assert_eq!(preview, display_text_tail(&full, limit));
            }
        }
    }
}
