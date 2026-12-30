use crate::alphacode_config_types::{DiagramDisplayMode, DiffDisplayMode};
use crate::alphacode_tui_messages::DisplayMessage;
use ratatui::layout::Alignment;
use ratatui::text::{Line, Span};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MessageCacheKey {
    width: u16,
    diff_mode: DiffDisplayMode,
    message_hash: u64,
    content_len: usize,
    diagram_mode: DiagramDisplayMode,
    centered: bool,
    mermaid_epoch: u64,
    mermaid_aspect_bucket: Option<u16>,
    show_alphagrep_output: bool,
    tool_call_details: bool,
}

#[derive(Default)]
struct MessageCacheState {
    entries: HashMap<MessageCacheKey, CachedLines>,
    order: VecDeque<MessageCacheKey>,
    cached_bytes: usize,
}

struct CachedLines {
    lines: Arc<Vec<Line<'static>>>,
    bytes: usize,
}

impl MessageCacheState {
    #[allow(dead_code)]
    fn get(&self, key: &MessageCacheKey) -> Option<Vec<Line<'static>>> {
        self.entries
            .get(key)
            .map(|entry| entry.lines.as_ref().clone())
    }

    fn get_shared(&self, key: &MessageCacheKey) -> Option<Arc<Vec<Line<'static>>>> {
        self.entries.get(key).map(|entry| Arc::clone(&entry.lines))
    }

    #[allow(dead_code)]
    fn insert(&mut self, key: MessageCacheKey, lines: Vec<Line<'static>>) {
        self.insert_shared(key, Arc::new(lines));
    }

    fn insert_shared(&mut self, key: MessageCacheKey, lines: Arc<Vec<Line<'static>>>) {
        let bytes = rendered_lines_size(&lines);
        if !cache_size_is_eligible(bytes) {
            return;
        }

        if let Some(previous) = self
            .entries
            .insert(key.clone(), CachedLines { lines, bytes })
        {
            self.cached_bytes = self.cached_bytes.saturating_sub(previous.bytes);
        } else {
            self.order.push_back(key.clone());
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);

        while self.order.len() > MESSAGE_CACHE_LIMIT || self.cached_bytes > MESSAGE_CACHE_BYTE_LIMIT
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(removed) = self.entries.remove(&oldest) {
                    self.cached_bytes = self.cached_bytes.saturating_sub(removed.bytes);
                }
            } else {
                break;
            }
        }
    }
}

/// Approximate the owned text and collection storage retained by rendered lines.
/// The estimate includes line and span slots as well as their text, so a few
/// unusually large tool outputs cannot crowd out the rest of the process's cache.
fn rendered_lines_size(lines: &[Line<'static>]) -> usize {
    lines.iter().fold(
        lines
            .len()
            .saturating_mul(std::mem::size_of::<Line<'static>>()),
        |total, line| {
            total.saturating_add(
                line.spans.iter().fold(
                    line.spans
                        .len()
                        .saturating_mul(std::mem::size_of::<Span<'static>>()),
                    |span_total, span| span_total.saturating_add(span.content.len()),
                ),
            )
        },
    )
}

static MESSAGE_CACHE: OnceLock<Mutex<MessageCacheState>> = OnceLock::new();

fn message_cache() -> &'static Mutex<MessageCacheState> {
    MESSAGE_CACHE.get_or_init(|| Mutex::new(MessageCacheState::default()))
}

const MESSAGE_CACHE_LIMIT: usize = 2048;
const MESSAGE_CACHE_BYTE_LIMIT: usize = 64 * 1024 * 1024;

fn cache_size_is_eligible(bytes: usize) -> bool {
    bytes <= MESSAGE_CACHE_BYTE_LIMIT
}

/// Compute the cache key from the current message contents. Public message
/// fields can be edited in place, so buffer addresses cannot validate a memo:
/// this deliberately does not memoize. Callers that know the transcript's
/// `display_messages_version` memoize per (version, transcript identity)
/// instead — see `transcript_message_hash` in the TUI prepare path, whose
/// soundness rests on the version bumping on every mutation.
pub fn memoized_stable_cache_hash(msg: &DisplayMessage) -> u64 {
    msg.stable_cache_hash()
}

/// Runtime-sensitive inputs that affect message rendering but are not intrinsic to a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MessageCacheContext {
    pub diagram_mode: DiagramDisplayMode,
    pub centered: bool,
    pub mermaid_epoch: u64,
    pub mermaid_aspect_bucket: Option<u16>,
    pub show_alphagrep_output: bool,
    pub tool_call_details: bool,
}

pub fn left_pad_lines_for_centered_mode(lines: &mut [Line<'static>], width: u16) {
    let max_line_width = lines.iter().map(Line::width).max().unwrap_or(0);
    let pad = (width as usize).saturating_sub(max_line_width) / 2;
    if pad == 0 {
        return;
    }

    // Most terminal gutters fit in this shared slice. Cached transcript lines
    // can borrow their indentation for the lifetime of the process.
    const SPACES: &str = concat!(
        "                                                                ",
        "                                                                ",
    );
    let padding = match SPACES.get(..pad) {
        Some(spaces) => Span::raw(spaces),
        None => Span::raw(" ".repeat(pad)),
    };
    for line in lines {
        line.spans.insert(0, padding.clone());
        line.alignment = Some(Alignment::Left);
    }
}

pub fn centered_wrap_width(width: u16, centered: bool, centered_max_width: usize) -> usize {
    let width = width as usize;
    if centered {
        width.min(centered_max_width).max(1)
    } else {
        width.max(1)
    }
}

pub fn get_cached_message_lines<F>(
    msg: &DisplayMessage,
    width: u16,
    diff_mode: DiffDisplayMode,
    context: MessageCacheContext,
    render: F,
) -> Vec<Line<'static>>
where
    F: FnOnce(&DisplayMessage, u16, DiffDisplayMode) -> Vec<Line<'static>>,
{
    get_cached_message_lines_shared(msg, width, diff_mode, context, render)
        .as_ref()
        .clone()
}

/// Zero-copy variant: returns `Arc` so hot per-frame hits share the cached
/// `Vec<Line>` without deep-cloning every `Span`/`String`. Prefer this in
/// render loops; only clone to `Vec` at the final draw boundary if needed.
pub fn get_cached_message_lines_shared<F>(
    msg: &DisplayMessage,
    width: u16,
    diff_mode: DiffDisplayMode,
    context: MessageCacheContext,
    render: F,
) -> Arc<Vec<Line<'static>>>
where
    F: FnOnce(&DisplayMessage, u16, DiffDisplayMode) -> Vec<Line<'static>>,
{
    if cfg!(test) {
        return Arc::new(render(msg, width, diff_mode));
    }

    let message_hash = memoized_stable_cache_hash(msg);

    let key = MessageCacheKey {
        width,
        diff_mode,
        message_hash,
        content_len: msg.content.len(),
        diagram_mode: context.diagram_mode,
        centered: context.centered,
        mermaid_epoch: context.mermaid_epoch,
        mermaid_aspect_bucket: context.mermaid_aspect_bucket,
        show_alphagrep_output: context.show_alphagrep_output,
        tool_call_details: context.tool_call_details,
    };

    // Fast path: shared hit with a single lock, no deep clone.
    {
        let cache = match message_cache().lock() {
            Ok(c) => c,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(shared) = cache.get_shared(&key) {
            return shared;
        }
    }

    let lines = Arc::new(render(msg, width, diff_mode));
    let mut cache = match message_cache().lock() {
        Ok(c) => c,
        Err(poisoned) => poisoned.into_inner(),
    };
    // Re-check under lock: another thread may have inserted while rendering.
    if let Some(shared) = cache.get_shared(&key) {
        return shared;
    }
    cache.insert_shared(key, Arc::clone(&lines));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_key(message_hash: u64) -> MessageCacheKey {
        MessageCacheKey {
            width: 80,
            diff_mode: DiffDisplayMode::Inline,
            message_hash,
            content_len: 1,
            diagram_mode: DiagramDisplayMode::None,
            centered: false,
            mermaid_epoch: 0,
            mermaid_aspect_bucket: None,
            show_alphagrep_output: false,
            tool_call_details: false,
        }
    }

    #[test]
    fn centered_wrap_width_caps_centered_width() {
        assert_eq!(centered_wrap_width(120, true, 96), 96);
        assert_eq!(centered_wrap_width(80, true, 96), 80);
        assert_eq!(centered_wrap_width(120, false, 96), 120);
    }

    #[test]
    fn left_pad_lines_aligns_to_centered_block() {
        let mut lines = vec![Line::from("abc")];
        left_pad_lines_for_centered_mode(&mut lines, 9);
        assert_eq!(lines[0].to_string(), "   abc");
        assert_eq!(lines[0].alignment, Some(Alignment::Left));
    }

    #[test]
    fn rendered_line_size_includes_text_and_collection_storage() {
        let empty = rendered_lines_size(&[]);
        let text = rendered_lines_size(&[Line::from("cached output")]);
        assert!(text >= empty + "cached output".len());
    }

    #[test]
    fn outputs_over_the_cache_budget_are_not_retained() {
        assert!(cache_size_is_eligible(MESSAGE_CACHE_BYTE_LIMIT));
        assert!(!cache_size_is_eligible(MESSAGE_CACHE_BYTE_LIMIT + 1));
    }

    #[test]
    fn byte_limit_evicts_old_entries_and_keeps_recent_render() {
        let mut state = MessageCacheState::default();
        let oldest = cache_key(1);
        let recent = cache_key(2);
        let tiny = Arc::new(vec![Line::from("x")]);
        let tiny_size = rendered_lines_size(&tiny);
        let oldest_size = MESSAGE_CACHE_BYTE_LIMIT - tiny_size / 2;
        state.entries.insert(
            oldest.clone(),
            CachedLines {
                lines: Arc::clone(&tiny),
                bytes: oldest_size,
            },
        );
        state.order.push_back(oldest.clone());
        state.cached_bytes = oldest_size;

        state.insert_shared(recent.clone(), tiny);

        assert!(!state.entries.contains_key(&oldest));
        assert!(state.entries.contains_key(&recent));
        assert!(state.cached_bytes <= MESSAGE_CACHE_BYTE_LIMIT);
    }
}
