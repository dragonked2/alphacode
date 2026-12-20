//! Text layout.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WrappedInputSegment {
    pub(super) text: String,
    pub(super) start_byte: usize,
    pub(super) end_byte: usize,
    pub(super) start_grapheme: usize,
    pub(super) end_grapheme: usize,
    pub(super) display_width: usize,
    pub(super) raw_line: usize,
    pub(super) start_col: usize,
}

impl WrappedInputSegment {
    pub(super) fn new(
        start_byte: usize,
        start_grapheme: usize,
        raw_line: usize,
        start_col: usize,
    ) -> Self {
        Self {
            text: String::new(),
            start_byte,
            end_byte: start_byte,
            start_grapheme,
            end_grapheme: start_grapheme,
            display_width: 0,
            raw_line,
            start_col,
        }
    }

    pub(super) fn finish(mut self, input: &str, end_byte: usize, end_grapheme: usize) -> Self {
        self.text = input[self.start_byte..end_byte].to_owned();
        self.end_byte = end_byte;
        self.end_grapheme = end_grapheme;
        self
    }
}

/// Shared by cursor painting and click mapping; never assume the tail of a
/// long draft is visible after the user moves the caret upward.
pub(super) fn input_scroll_offset(
    total: usize,
    hints: usize,
    height: usize,
    cursor_line: usize,
) -> usize {
    let visible = height.saturating_sub(hints).max(1);
    if total <= visible {
        0
    } else {
        cursor_line
            .saturating_add(1)
            .saturating_sub(visible)
            .min(total - visible)
    }
}

/// Wrapped/raw text plus the wrapped-to-raw line map for the composer's
/// copy-selection snapshot. Wrapped rows mirror `wrap_input_segments` exactly
/// (the same function that lays out the rendered rows), while raw lines are
/// the logical `\n`-separated input lines, so copying a selection that spans
/// a soft wrap yields the original text without injected line breaks.
pub(crate) fn input_copy_snapshot_parts(
    input: &str,
    segments: &[WrappedInputSegment],
) -> (Vec<String>, Vec<String>, Vec<super::super::WrappedLineMap>) {
    let raw_lines: Vec<String> = input.split('\n').map(str::to_owned).collect();

    let mut wrapped_plain = Vec::with_capacity(segments.len());
    let mut line_map = Vec::with_capacity(segments.len());
    for segment in segments {
        line_map.push(super::super::WrappedLineMap {
            raw_line: segment.raw_line,
            start_col: segment.start_col,
            end_col: segment.start_col + segment.display_width,
        });
        wrapped_plain.push(segment.text.clone());
    }
    (wrapped_plain, raw_lines, line_map)
}

/// Build copy text once per retained layout, rather than cloning every row on
/// idle repaints and caret movement. Pointer identity ties this to the exact
/// content/width geometry without hashing the draft a second time.
pub(super) fn input_copy_snapshot(
    input: &str,
    segments: &std::rc::Rc<Vec<WrappedInputSegment>>,
) -> super::super::InputCopySnapshotData {
    let build = || {
        let (wrapped, raw, map) = input_copy_snapshot_parts(input, segments);
        super::super::InputCopySnapshotData {
            wrapped_copy_offsets: std::sync::Arc::new(vec![0; wrapped.len()]),
            wrapped_plain_lines: std::sync::Arc::new(wrapped),
            raw_plain_lines: std::sync::Arc::new(raw),
            wrapped_line_map: std::sync::Arc::new(map),
        }
    };
    INPUT_LAYOUT_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_mut() {
            Some(cached) if std::rc::Rc::ptr_eq(segments, &cached.segments) => {
                cached.copy_snapshot.get_or_insert_with(build).clone()
            }
            _ => build(),
        }
    })
}

// Retain one bounded large draft. Falling out of this cache used to repeat
// full grapheme layout during both height measurement and drawing each key.
pub(crate) const INPUT_LAYOUT_CACHE_BYTES: usize = 4 * 1024 * 1024;

pub(super) const INPUT_LAYOUT_CACHE_ROWS: usize = 64 * 1024;

pub(crate) struct InputLayoutCache {
    pub(super) input: String,
    pub(super) width: usize,
    pub(super) segments: std::rc::Rc<Vec<WrappedInputSegment>>,
    pub(super) copy_snapshot: Option<super::super::InputCopySnapshotData>,
}

thread_local! {
    // One draft per UI thread, with explicit text/row limits. Cursor changes
    // and repeated frames reuse geometry; content and width changes invalidate it.
    pub(crate) static INPUT_LAYOUT_CACHE: std::cell::RefCell<Option<InputLayoutCache>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn wrap_input_segments(
    input: &str,
    line_width: usize,
) -> std::rc::Rc<Vec<WrappedInputSegment>> {
    INPUT_LAYOUT_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.width == line_width
            && cached.input == input
        {
            return std::rc::Rc::clone(&cached.segments);
        }
        // Height measurement normally releases its Rc before the next edit.
        // Reuse untouched rows in that case. A retained reader keeps a stable
        // snapshot and takes the existing copy-on-write path below.
        if let Some(cached) = slot.as_mut()
            && cached.width == line_width
            && input.len() <= INPUT_LAYOUT_CACHE_BYTES
            && let Some(rows) = std::rc::Rc::get_mut(&mut cached.segments)
        {
            let prefix = common_input_prefix_bytes(&cached.input, input);
            let restart = reflow_start(input, prefix, rows);
            let base = &rows[restart];
            let first = WrappedInputSegment::new(
                base.start_byte,
                base.start_grapheme,
                base.raw_line,
                base.start_col,
            );
            cached.copy_snapshot = None;
            rows.truncate(restart);
            append_input_segments(input, line_width, first, rows);
            if rows.len() > INPUT_LAYOUT_CACHE_ROWS {
                let segments = std::rc::Rc::clone(&cached.segments);
                *slot = None;
                return segments;
            }
            // A changed multibyte character may share a leading byte.
            let shared = input.floor_char_boundary(prefix);
            cached.input.truncate(shared);
            cached.input.push_str(&input[shared..]);
            if cached.input.capacity() > INPUT_LAYOUT_CACHE_BYTES {
                cached.input.shrink_to_fit();
            }
            return std::rc::Rc::clone(&cached.segments);
        }
        let segments = std::rc::Rc::new(match slot.as_ref() {
            Some(cached) if cached.width == line_width => {
                update_input_segments(&cached.input, input, line_width, &cached.segments)
            }
            _ => compute_input_segments(input, line_width),
        });
        *slot = if input.len() <= INPUT_LAYOUT_CACHE_BYTES
            && segments.len() <= INPUT_LAYOUT_CACHE_ROWS
        {
            Some(InputLayoutCache {
                input: input.to_string(),
                width: line_width,
                segments: std::rc::Rc::clone(&segments),
                copy_snapshot: None,
            })
        } else {
            None
        };
        segments
    })
}

pub(crate) fn compute_input_segments(input: &str, line_width: usize) -> Vec<WrappedInputSegment> {
    let mut segments = Vec::new();
    append_input_segments(
        input,
        line_width,
        WrappedInputSegment::new(0, 0, 0, 0),
        &mut segments,
    );
    segments
}

/// Continue at a known boundary while retaining the full string as Unicode
/// context. Segmenting an isolated suffix would break regional-indicator
/// parity and other clusters that depend on preceding code points.
fn append_input_segments(
    input: &str,
    line_width: usize,
    mut row: WrappedInputSegment,
    segments: &mut Vec<WrappedInputSegment>,
) {
    let mut pos = row.start_byte;
    let mut grapheme_count = row.start_grapheme;
    let mut raw_line = row.raw_line;
    let mut col = row.start_col;
    let mut cursor = unicode_segmentation::GraphemeCursor::new(pos, input.len(), true);
    let mut fallback: Option<Box<dyn Iterator<Item = usize> + '_>> = None;
    loop {
        let next = if let Some(boundaries) = fallback.as_mut() {
            boundaries.next()
        } else {
            match cursor.next_boundary(input, 0) {
                Ok(boundary) => boundary,
                Err(_) => {
                    // Reconstruct boundaries from the complete draft if the
                    // cursor requests context despite receiving the full text.
                    let restart_pos = pos;
                    let mut boundaries: Box<dyn Iterator<Item = usize> + '_> = Box::new(
                        input
                            .grapheme_indices(true)
                            .map(|(offset, grapheme)| offset + grapheme.len())
                            .filter(move |end| *end > restart_pos),
                    );
                    let boundary = boundaries.next();
                    fallback = Some(boundaries);
                    boundary
                }
            }
        };
        let Some(end) = next else {
            break;
        };
        let grapheme = &input[pos..end];
        if grapheme.ends_with('\n') {
            segments.push(row.finish(input, pos, grapheme_count));
            grapheme_count += 1;
            raw_line += 1;
            col = 0;
            row = WrappedInputSegment::new(end, grapheme_count, raw_line, col);
        } else {
            let width = unicode_width::UnicodeWidthStr::width(grapheme);
            if row.start_grapheme < grapheme_count && row.display_width + width > line_width {
                segments.push(row.finish(input, pos, grapheme_count));
                row = WrappedInputSegment::new(pos, grapheme_count, raw_line, col);
            }
            row.display_width += width;
            col += width;
            grapheme_count += 1;
        }
        pos = end;
    }
    segments.push(row.finish(input, input.len(), grapheme_count));
}

pub(super) fn common_input_prefix_bytes(previous: &str, input: &str) -> usize {
    // Slice equality uses fast byte comparisons even in debug builds. Avoid
    // walking every byte through an iterator for a one-character tail edit.
    let shared_len = previous.len().min(input.len());
    let mut pos = 0;
    while pos + 64 <= shared_len
        && previous.as_bytes()[pos..pos + 64] == input.as_bytes()[pos..pos + 64]
    {
        pos += 64;
    }
    pos + previous.as_bytes()[pos..shared_len]
        .iter()
        .zip(&input.as_bytes()[pos..shared_len])
        .position(|(before, after)| before != after)
        .unwrap_or(shared_len - pos)
}

fn reflow_start(input: &str, prefix: usize, segments: &[WrappedInputSegment]) -> usize {
    // Reflow at least the row before the changed one: an inserted combining
    // mark, ZWJ or newline can join the previous cluster or change its wrapping.
    let mut restart = segments
        .partition_point(|row| row.end_byte < prefix)
        .min(segments.len().saturating_sub(1))
        .saturating_sub(1);
    while restart > 0
        && !unicode_segmentation::GraphemeCursor::new(
            segments[restart].start_byte,
            input.len(),
            true,
        )
        .is_boundary(input, 0)
        .unwrap_or_else(|_| {
            input
                .grapheme_indices(true)
                .any(|(offset, _)| offset == segments[restart].start_byte)
        })
    {
        restart -= 1;
    }
    restart
}

pub(crate) fn update_input_segments(
    previous: &str,
    input: &str,
    line_width: usize,
    segments: &[WrappedInputSegment],
) -> Vec<WrappedInputSegment> {
    if segments.is_empty() {
        return compute_input_segments(input, line_width);
    }
    let prefix = common_input_prefix_bytes(previous, input);
    let restart = reflow_start(input, prefix, segments);
    let base = &segments[restart];
    let mut updated = Vec::with_capacity(segments.len());
    updated.extend_from_slice(&segments[..restart]);
    append_input_segments(
        input,
        line_width,
        WrappedInputSegment::new(
            base.start_byte,
            base.start_grapheme,
            base.raw_line,
            base.start_col,
        ),
        &mut updated,
    );
    updated
}

pub(super) fn input_cursor_location(
    input: &str,
    cursor_pos: usize,
    segments: &[WrappedInputSegment],
) -> (usize, usize) {
    if segments.is_empty() {
        return (0, 0);
    }
    let cursor_pos = cursor_pos.min(input.len());
    let mut line = segments
        .partition_point(|row| row.end_byte < cursor_pos)
        .min(segments.len().saturating_sub(1));
    // A stale byte cursor inside CRLF still belongs to the preceding row.
    if line > 0 && cursor_pos < segments[line].start_byte {
        line -= 1;
    }
    let segment = &segments[line];
    if cursor_pos >= segment.end_byte && !segment.text.is_empty() {
        return (line, segment.display_width);
    }
    let local = crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
        &segment.text,
        cursor_pos.saturating_sub(segment.start_byte),
    );
    // Shared soft-wrap boundaries belong to the preceding row. A stale byte
    // offset inside this row's first cluster also rounds down to that boundary.
    if line > 0 && local == 0 && segments[line - 1].end_grapheme == segment.start_grapheme {
        return (line - 1, segments[line - 1].display_width);
    }
    (
        line,
        cursor_col_for_segment(segment, segment.start_grapheme + local),
    )
}

pub(crate) fn cursor_col_for_segment(
    segment: &WrappedInputSegment,
    cursor_grapheme_pos: usize,
) -> usize {
    let graphemes_before = cursor_grapheme_pos.saturating_sub(segment.start_grapheme);
    segment
        .text
        .graphemes(true)
        .take(graphemes_before)
        .map(unicode_width::UnicodeWidthStr::width)
        .sum()
}

pub(super) fn grapheme_offset_for_clicked_column(
    text: &str,
    target_col: usize,
    display_width: usize,
) -> usize {
    if target_col >= display_width {
        return text.graphemes(true).count();
    }

    let mut display_col = 0;
    let mut graphemes_before = 0;
    for grapheme in text.graphemes(true) {
        let cw = unicode_width::UnicodeWidthStr::width(grapheme);
        if cw == 0 {
            graphemes_before += 1;
            continue;
        }
        if target_col < display_col + cw {
            if (target_col - display_col).saturating_mul(2) >= cw {
                graphemes_before += 1;
            }
            return graphemes_before;
        }
        display_col += cw;
        graphemes_before += 1;
    }

    graphemes_before
}

pub(super) fn rendered_segment_display_width(segment: &WrappedInputSegment) -> usize {
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        return segment.display_width;
    }
    let rendered = crate::alphacode_render_core::prepare_rtl_text(&segment.text);
    rendered
        .as_ref()
        .graphemes(true)
        .map(unicode_width::UnicodeWidthStr::width)
        .sum()
}

pub(super) fn rendered_input_cursor_col(segment: &WrappedInputSegment, cursor_pos: usize) -> usize {
    let local_byte = cursor_pos
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        let local_grapheme = crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
            &segment.text,
            local_byte,
        );
        return cursor_col_for_segment(segment, segment.start_grapheme + local_grapheme);
    }
    crate::alphacode_render_core::bidi::visual_cursor_col_for_text(&segment.text, local_byte)
}

pub(super) fn rendered_input_selection_cols(
    segment: &WrappedInputSegment,
    sel_start: usize,
    sel_end: usize,
) -> Option<(usize, usize)> {
    let local_start = sel_start
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    let local_end = sel_end
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    if local_start >= local_end {
        return None;
    }
    let row_start = segment.start_grapheme
        + crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
            &segment.text,
            local_start,
        );
    let row_end = segment.start_grapheme
        + crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(&segment.text, local_end);
    if row_start >= row_end {
        return None;
    }
    Some((
        cursor_col_for_segment(segment, row_start),
        cursor_col_for_segment(segment, row_end),
    ))
}

pub(crate) fn byte_offset_for_rendered_col(
    segment: &WrappedInputSegment,
    target_col: usize,
) -> usize {
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        let grapheme_offset =
            grapheme_offset_for_clicked_column(&segment.text, target_col, segment.display_width);
        return segment.start_byte
            + crate::alphacode_tui::tui::core::grapheme_index_to_byte_offset(
                &segment.text,
                grapheme_offset,
            );
    }
    segment.start_byte
        + crate::alphacode_render_core::bidi::byte_offset_for_visual_col_in_text(
            &segment.text,
            target_col,
        )
}

pub(crate) fn input_cursor_pos_from_screen(
    app: &dyn TuiState,
    area: Rect,
    _next_prompt: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    if !layout_utils::point_in_rect(column, row, area) {
        return None;
    }

    let area = composer_inner_area(area);
    // Clicks on the top border row or either wall are chrome, not text: do
    // not move the caret for them.
    if area.height == 0
        || row < area.y
        || row >= area.bottom()
        || column < area.x
        || column >= area.right()
    {
        return None;
    }

    let input_text = app.input();
    let mode = composer_mode(input_text, app.is_remote_mode());
    let columns = ComposerColumns::new(app, mode, area.width);
    let prompt_len = columns.prompt.len();
    let line_width = columns.line_width;
    if line_width == 0 {
        return Some(app.cursor_pos().min(input_text.len()));
    }

    let wrapped_lines = wrap_input_segments(input_text, line_width);
    // Rendering drops hints when the interior has only one row.
    let hint_lines = if area.height > 1 {
        input_hint_line_height(app) as usize
    } else {
        0
    };
    let visible_height = area.height as usize;
    let total_input_lines = wrapped_lines.len().max(1);

    let (cursor_line, _) = input_cursor_location(input_text, app.cursor_pos(), &wrapped_lines);
    let scroll_offset =
        input_scroll_offset(total_input_lines, hint_lines, visible_height, cursor_line);

    let screen_line = row.saturating_sub(area.y) as usize;
    if screen_line < hint_lines {
        return None;
    }

    let max_visible_input_lines = visible_height.saturating_sub(hint_lines).max(1);
    let input_screen_line = screen_line.saturating_sub(hint_lines);
    let line_index = (scroll_offset
        + input_screen_line.min(max_visible_input_lines.saturating_sub(1)))
    .min(wrapped_lines.len().saturating_sub(1));
    let segment = &wrapped_lines[line_index];

    let actual_line_width = prompt_len + rendered_segment_display_width(segment);
    let text_start_x = if app.centered_mode() {
        let center_offset = usize::from(centered_line_offset(
            columns.text_width,
            actual_line_width.min(usize::from(u16::MAX)) as u16,
        ));
        area.x as usize + center_offset + prompt_len
    } else {
        area.x as usize + prompt_len
    };
    let target_col = column.saturating_sub(text_start_x as u16) as usize;
    Some(byte_offset_for_rendered_col(segment, target_col))
}

#[cfg(test)]
pub(crate) fn wrap_input_text(
    input: &str,
    cursor_pos: usize,
    line_width: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let segments = wrap_input_segments(input, line_width);
    wrap_input_text_with_segments(
        input,
        cursor_pos,
        &segments,
        line_width,
        num_str,
        prompt_char,
        caret_color,
        prompt_len,
    )
}

/// Full-row test adapter. Production styling is bounded to visible rows.
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "Composer layout carries explicit render state to avoid hidden coupling"
)]
pub(super) fn wrap_input_text_with_segments(
    input: &str,
    cursor_pos: usize,
    wrapped_segments: &[WrappedInputSegment],
    line_width: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let (cursor_line, cursor_col) = input_cursor_location(input, cursor_pos, wrapped_segments);

    let empty_placeholder = input
        .is_empty()
        .then(|| empty_composer_placeholder(line_width));

    let lines = wrapped_segments
        .iter()
        .enumerate()
        .map(|(idx, segment)| {
            input_segment_line(
                segment,
                idx,
                num_str,
                prompt_char,
                caret_color,
                prompt_len,
                empty_placeholder,
            )
        })
        .collect();

    (lines, cursor_line, cursor_col)
}

pub(super) fn input_segment_line(
    segment: &WrappedInputSegment,
    idx: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
    empty_placeholder: Option<&str>,
) -> Line<'static> {
    // One preparation path for the painted text: show tabs as the single cell
    // layout already counted (ratatui drops control characters), then apply
    // Arabic/RTL shaping so visual order matches logical order.
    let text = || {
        let tabbed = segment.text.replace('\t', "⇥");
        if crate::alphacode_render_core::contains_rtl(&tabbed) {
            crate::alphacode_render_core::prepare_rtl_text(&tabbed).into_owned()
        } else {
            tabbed
        }
    };
    if idx == 0 {
        let mut spans = vec![
            Span::styled(
                num_str.to_string(),
                Style::default().fg(rainbow_prompt_color(0)),
            ),
            Span::styled(prompt_char.to_string(), Style::default().fg(caret_color)),
        ];
        if let Some(placeholder) = empty_placeholder {
            spans.push(Span::styled(
                placeholder.to_owned(),
                Style::default()
                    .fg(dim_color())
                    .add_modifier(Modifier::ITALIC),
            ));
        } else {
            spans.push(Span::raw(text()));
        }
        Line::from(spans)
    } else {
        Line::from(vec![Span::raw(" ".repeat(prompt_len)), Span::raw(text())])
    }
}

pub(super) fn empty_composer_placeholder(max_width: usize) -> &'static str {
    use unicode_width::UnicodeWidthStr;

    [
        "Ask about your project or describe a task",
        "Ask about your project",
        "Type a message",
        "Type here",
        "Ask",
    ]
    .into_iter()
    .find(|candidate| candidate.width() <= max_width)
    .unwrap_or("")
}
