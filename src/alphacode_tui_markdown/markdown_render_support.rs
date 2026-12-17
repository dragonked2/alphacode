use super::*;

/// Extract plain text from a styled line.
///
/// Pre-allocates with estimated capacity to avoid reallocations
/// on the hot render path. Most lines are < 120 chars.
pub(super) fn line_plain_text(line: &Line<'_>) -> String {
    let estimated_len: usize = line.spans.iter().map(|s| s.content.len()).sum();
    let mut result = String::with_capacity(estimated_len.min(256));
    for span in &line.spans {
        result.push_str(span.content.as_ref());
    }
    result
}

pub fn extract_copy_targets_from_rendered_lines(lines: &[Line<'static>]) -> Vec<RawCopyTarget> {
    let mut targets = Vec::new();

    let mut idx = 0usize;
    while idx < lines.len() {
        let text = line_plain_text(&lines[idx]);
        let trimmed = text.trim_start();
        // Successful LaTeX image renders emit a dim `math` label followed by an
        // image placeholder. The source is kept in a bounded hash registry so
        // both the inline badge and semantic text selection can recover the
        // original markup instead of copying an opaque image marker.
        if trimmed == "math"
            && let Some(marker) = lines.get(idx + 1)
            && let Some(source) = latex_image::copy_source_for_placeholder(marker)
        {
            let rows = mermaid::parse_inline_image_placeholder(marker)
                .map(|(_, rows, _)| rows as usize)
                .unwrap_or(1)
                .max(1);
            let end = (idx + 1 + rows).min(lines.len());
            targets.push(RawCopyTarget {
                kind: CopyTargetKind::Math {
                    display: source.display,
                },
                content: latex_image::copy_text(&source),
                start_raw_line: idx,
                end_raw_line: end,
                badge_raw_line: idx,
            });
            idx = end;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("┌─ ") {
            let label = rest.trim();
            let language = if label.is_empty() || label == "code" {
                None
            } else {
                Some(label.to_string())
            };
            let start = idx;
            let badge_line = idx;
            idx += 1;
            let mut content_lines = Vec::new();
            while idx < lines.len() {
                let line_text = line_plain_text(&lines[idx]);
                let line_trimmed = line_text.trim_start();
                if line_trimmed.starts_with("└─") {
                    idx += 1;
                    break;
                }
                if let Some(code) = line_trimmed.strip_prefix("│ ") {
                    content_lines.push(code.to_string());
                }
                idx += 1;
            }
            targets.push(RawCopyTarget {
                kind: CopyTargetKind::CodeBlock { language },
                content: content_lines.join("\n"),
                start_raw_line: start,
                end_raw_line: idx,
                badge_raw_line: badge_line,
            });
            continue;
        }
        // Blockquote lines render flush-left with a `│ ` gutter (repeated when
        // nested). Code/math frame bodies also use the gutter, but those are
        // consumed by the `┌─` frame branch above, so any gutter line reached
        // here belongs to a blockquote.
        if is_blockquote_gutter_line(&text) {
            let start = idx;
            let mut content_lines = Vec::new();
            while idx < lines.len() {
                let line_text = line_plain_text(&lines[idx]);
                if is_blockquote_gutter_line(&line_text) {
                    content_lines.push(strip_blockquote_gutter(&line_text).to_string());
                    idx += 1;
                    continue;
                }
                // Nested quotes (and multi-paragraph quotes) render a blank
                // separator line between gutter runs. Bridge blank lines when
                // the run resumes with another gutter line so the whole quote
                // gets a single badge.
                if line_text.trim().is_empty() {
                    let mut probe = idx + 1;
                    while probe < lines.len() && line_plain_text(&lines[probe]).trim().is_empty() {
                        probe += 1;
                    }
                    if probe < lines.len()
                        && is_blockquote_gutter_line(&line_plain_text(&lines[probe]))
                    {
                        for _ in idx..probe {
                            content_lines.push(String::new());
                        }
                        idx = probe;
                        continue;
                    }
                }
                break;
            }
            targets.push(RawCopyTarget {
                kind: CopyTargetKind::Blockquote,
                content: content_lines.join("\n"),
                start_raw_line: start,
                end_raw_line: idx,
                badge_raw_line: start,
            });
            continue;
        }
        idx += 1;
    }

    targets
}

/// A rendered blockquote line starts (without indentation) with the `│ `
/// gutter or is a bare `│` continuation. Table rows use ` │ ` separators
/// mid-line and pad the first cell, so requiring a flush-left gutter avoids
/// misclassifying them.
fn is_blockquote_gutter_line(text: &str) -> bool {
    text.starts_with("│ ") || text.trim_end() == "│"
}

/// Strip every leading `│ ` gutter level (nested quotes repeat it) from a
/// rendered blockquote line.
fn strip_blockquote_gutter(text: &str) -> &str {
    let mut rest = text;
    loop {
        if let Some(next) = rest.strip_prefix("│ ") {
            rest = next;
        } else if rest.trim_end() == "│" {
            return "";
        } else {
            return rest;
        }
    }
}

fn cell_display_width(text: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    text.graphemes(true).map(UnicodeWidthStr::width).sum()
}

/// Render a table as styled lines, honoring the delimiter row's
/// per-column alignment.
///
/// Uses pre-allocated buffers and avoids intermediate `format!` calls
/// where possible for better performance on large tables.
pub(super) fn render_table_aligned(
    rows: &[Vec<String>],
    max_width: Option<usize>,
    alignments: &[crate::alphacode_render_core::Alignment],
) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return vec![];
    }

    // Calculate column widths on display-shaped cells so Lam-Alif ligatures
    // (width 2 -> 1 in PresentationForms) or normalized pasted Forms-B
    // (width 1 -> 2 in StandardUnicode) never misalign `│` column borders.
    let native_shaping = crate::alphacode_render_core::is_native_shaping_active();
    let shaped_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    if !crate::alphacode_render_core::contains_rtl(cell) {
                        cell.clone()
                    } else if native_shaping {
                        crate::alphacode_render_core::normalize_rtl_text(cell).into_owned()
                    } else {
                        crate::alphacode_render_core::shape_rtl_text(cell)
                    }
                })
                .collect()
        })
        .collect();

    let num_cols = shaped_rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut col_widths: Vec<usize> = vec![0; num_cols];

    const MIN_READABLE_TABLE_CELL_WIDTH: usize = 5;
    if let Some(max_width) = max_width
        && num_cols > 0
        && max_width
            < num_cols
                .saturating_mul(MIN_READABLE_TABLE_CELL_WIDTH)
                .saturating_add(num_cols.saturating_sub(1).saturating_mul(3))
    {
        return render_stacked_table(&shaped_rows, max_width);
    }

    for row in &shaped_rows {
        for (i, cell) in row.iter().enumerate() {
            if i < col_widths.len() {
                col_widths[i] = col_widths[i].max(cell_display_width(cell.as_str()));
            }
        }
    }

    // Apply max width constraint
    if let Some(max_w) = max_width {
        let separator_space = if num_cols > 1 { (num_cols - 1) * 3 } else { 0 };
        let available = max_w.saturating_sub(separator_space);

        if available > 0 && num_cols > 0 {
            let total_width: usize = col_widths.iter().sum();
            if total_width > available {
                let min_col_width = (available / num_cols).clamp(1, MIN_READABLE_TABLE_CELL_WIDTH);
                for width in &mut col_widths {
                    *width = (*width).max(min_col_width);
                }
                while col_widths.iter().sum::<usize>() > available {
                    if let Some((idx, _)) = col_widths
                        .iter()
                        .enumerate()
                        .filter(|(_, width)| **width > min_col_width)
                        .max_by_key(|(_, width)| **width)
                    {
                        col_widths[idx] -= 1;
                    } else {
                        break;
                    }
                }
            }
        }
    }

    // Pre-allocate result lines
    let estimated_lines = shaped_rows.len() + shaped_rows.len() / 2; // rough estimate including separators
    let mut lines = Vec::with_capacity(estimated_lines);
    let separator_style = Style::default().fg(crate::alphacode_tui_style::theme::dim_color());
    let header_style = Style::default()
        .fg(crate::alphacode_tui_style::theme::heading_color())
        .add_modifier(ratatui::style::Modifier::BOLD | ratatui::style::Modifier::UNDERLINED);
    let cell_style = Style::default().fg(text_color());
    let sep_span_style = Style::default().fg(crate::alphacode_tui_style::theme::border_color());

    for (row_idx, row) in shaped_rows.iter().enumerate() {
        let cell_base_dirs: Vec<Option<unicode_bidi::Level>> = row
            .iter()
            .map(|cell| {
                if !native_shaping && crate::alphacode_render_core::contains_rtl(cell) {
                    Some(crate::alphacode_render_core::detect_dominant_direction(
                        cell,
                    ))
                } else {
                    None
                }
            })
            .collect();
        let wrapped_cells: Vec<Vec<String>> = row
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let col_width = col_widths
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| cell_display_width(cell.as_str()));
                let wrapped = wrap_table_cell(cell, col_width);
                if let Some(base) = cell_base_dirs.get(i).copied().flatten() {
                    wrapped
                        .into_iter()
                        .map(|physical_line| {
                            if crate::alphacode_render_core::contains_rtl(&physical_line) {
                                crate::alphacode_render_core::prepare_rtl_text_presentation(
                                    &physical_line,
                                    Some(base),
                                )
                                .into_owned()
                            } else {
                                physical_line
                            }
                        })
                        .collect()
                } else {
                    wrapped
                }
            })
            .collect();
        let physical_rows = wrapped_cells
            .iter()
            .map(|cell_lines| cell_lines.len())
            .max()
            .unwrap_or(1);

        for physical_idx in 0..physical_rows {
            let mut spans: Vec<Span<'static>> = Vec::with_capacity(num_cols * 2);

            for (i, cell_lines) in wrapped_cells.iter().enumerate() {
                let display_text = cell_lines
                    .get(physical_idx)
                    .map(String::as_str)
                    .unwrap_or("");
                let col_width = col_widths
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| cell_display_width(display_text));
                let text_width = cell_display_width(display_text);
                let pad = col_width.saturating_sub(text_width);

                // Build padded text with alignment — use pre-computed space strings
                let padded = match alignments.get(i).copied().unwrap_or_default() {
                    crate::alphacode_render_core::Alignment::Left => {
                        let mut s = String::with_capacity(display_text.len() + pad);
                        s.push_str(display_text);
                        s.extend(std::iter::repeat_n(' ', pad));
                        s
                    }
                    crate::alphacode_render_core::Alignment::Right => {
                        let mut s = String::with_capacity(display_text.len() + pad);
                        s.extend(std::iter::repeat_n(' ', pad));
                        s.push_str(display_text);
                        s
                    }
                    crate::alphacode_render_core::Alignment::Center => {
                        let left = pad / 2;
                        let right = pad - left;
                        let mut s = String::with_capacity(display_text.len() + pad);
                        s.extend(std::iter::repeat_n(' ', left));
                        s.push_str(display_text);
                        s.extend(std::iter::repeat_n(' ', right));
                        s
                    }
                };

                let style = if row_idx == 0 {
                    header_style
                } else {
                    cell_style
                };

                if i > 0 {
                    spans.push(Span::styled(" │ ", sep_span_style));
                }
                spans.push(Span::styled(padded, style));
            }

            lines.push(Line::from(spans).left_aligned());
        }

        // Separator after header row
        if row_idx == 0 {
            let mut separator =
                String::with_capacity(col_widths.iter().sum::<usize>() + num_cols * 3);
            for (i, &w) in col_widths.iter().enumerate() {
                if i > 0 {
                    separator.push_str("─┼─");
                }
                separator.extend(std::iter::repeat_n('─', w));
            }
            lines.push(Line::from(Span::styled(separator, separator_style)).left_aligned());
        }
    }

    lines
}

/// Render dense tables as labeled values when aligned columns would have to
/// shrink below five cells. This keeps every value visible on narrow terminals
/// instead of returning lines wider than the transcript and letting the right
/// side of the table disappear off-screen.
fn render_stacked_table(rows: &[Vec<String>], max_width: usize) -> Vec<Line<'static>> {
    let Some(headers) = rows.first() else {
        return Vec::new();
    };
    let header_style = Style::default()
        .fg(crate::alphacode_tui_style::theme::heading_color())
        .add_modifier(ratatui::style::Modifier::BOLD);
    let value_style = Style::default().fg(text_color());
    let mut lines = Vec::new();

    for row in rows.iter().skip(1) {
        for column in 0..headers.len().max(row.len()) {
            let label = headers
                .get(column)
                .map(String::as_str)
                .filter(|label| !label.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Column {}", column + 1));
            let value = row.get(column).map(String::as_str).unwrap_or_default();
            let line = Line::from(vec![
                Span::styled(format!("{label}: "), header_style),
                Span::styled(value.to_owned(), value_style),
            ])
            .left_aligned();
            lines.extend(crate::alphacode_tui_markdown::wrap_line(line, max_width));
        }
        lines.push(Line::default());
    }

    if rows.len() == 1 {
        for header in headers {
            let line = Line::from(Span::styled(header.clone(), header_style)).left_aligned();
            lines.extend(crate::alphacode_tui_markdown::wrap_line(line, max_width));
        }
    }

    lines
}

fn wrap_table_cell(cell: &str, width: usize) -> Vec<String> {
    if width == 0 || cell.is_empty() {
        return vec![String::new()];
    }

    let mut lines = Vec::with_capacity(2); // most cells fit in 1-2 lines
    let mut current = String::with_capacity(width);
    let mut current_width = 0usize;

    for word in cell.split(' ') {
        let word_width = cell_display_width(word);
        let space_width = usize::from(!current.is_empty());

        if !current.is_empty() && current_width + space_width + word_width <= width {
            current.push(' ');
            current.push_str(word);
            current_width += space_width + word_width;
            continue;
        }

        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }

        if word_width <= width {
            current.push_str(word);
            current_width = word_width;
        } else {
            for chunk in wrap_long_table_word(word, width) {
                if cell_display_width(chunk.as_str()) == width {
                    lines.push(chunk);
                } else {
                    current = chunk;
                    current_width = cell_display_width(current.as_str());
                }
            }
        }
    }

    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }

    lines
}

/// Break a long word into fixed-width chunks for table cell wrapping.
/// Pre-allocates the result Vec based on word length estimate.
fn wrap_long_table_word(word: &str, width: usize) -> Vec<String> {
    let estimated_chunks = (word.len() / width.max(1)) + 1;
    let mut chunks = Vec::with_capacity(estimated_chunks);
    let mut current = String::with_capacity(width);
    let mut current_width = 0usize;

    for ch in word.chars() {
        let ch_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if current_width + ch_width > width && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push(ch);
        current_width += ch_width;
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

/// Render a table with a specific max width constraint
pub fn render_table_with_width(rows: &[Vec<String>], max_width: usize) -> Vec<Line<'static>> {
    render_table_aligned(rows, Some(max_width), &[])
}

/// Highlight a code block with syntax highlighting (cached).
///
/// This is the primary entry point for code highlighting — uses a cache
/// to avoid re-highlighting the same code multiple times during streaming.
/// Returns a clone of the cached lines when found.
pub(super) fn highlight_code_cached(code: &str, lang: Option<&str>) -> Vec<Line<'static>> {
    let hash = hash_code(code, lang);

    // Check cache first — return clone of cached result
    if let Ok(cache) = HIGHLIGHT_CACHE.lock()
        && let Some(lines) = cache.get(hash)
    {
        if let Ok(mut state) = MARKDOWN_DEBUG.lock() {
            state.stats.highlight_cache_hits += 1;
        }
        return lines.clone();
    }

    // Cache miss — perform highlighting
    if let Ok(mut state) = MARKDOWN_DEBUG.lock() {
        state.stats.highlight_cache_misses += 1;
    }
    let lines = highlight_code(code, lang);

    // Store in cache for future lookups (with size limit)
    if let Ok(mut cache) = HIGHLIGHT_CACHE.lock() {
        const HIGHLIGHT_CACHE_MAX: usize = 512;
        if cache.entries.len() >= HIGHLIGHT_CACHE_MAX {
            // Clear half the cache when full (simple eviction)
            let keys: Vec<u64> = cache
                .entries
                .keys()
                .take(HIGHLIGHT_CACHE_MAX / 2)
                .copied()
                .collect();
            for k in keys {
                cache.entries.remove(&k);
            }
        }
        cache.entries.insert(hash, lines.clone());
    }

    lines
}

/// Highlight a code block with syntax highlighting.
///
/// Pre-allocates the result Vec with the known line count to avoid
/// reallocations during streaming. Each line's spans are built with
/// estimated capacity to minimize incremental growth.
pub(super) fn highlight_code(code: &str, lang: Option<&str>) -> Vec<Line<'static>> {
    let line_count = code.lines().count();
    let mut lines = Vec::with_capacity(line_count);

    // Find syntax for the language
    let syntax = lang
        .and_then(|l| SYNTAX_SET.find_syntax_by_token(l))
        .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());

    let theme = THEME_SET
        .themes
        .get("base16-ocean.dark")
        .or_else(|| THEME_SET.themes.get("base16-ocean"))
        .unwrap_or(&THEME_SET.themes["base16-ocean.dark"]);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let fallback_style = Style::default().fg(code_fg());

    for line in code.lines() {
        match highlighter.highlight_line(line, &SYNTAX_SET) {
            Ok(ranges) => {
                let spans: Vec<Span<'static>> = ranges
                    .into_iter()
                    .map(|(style, text)| {
                        Span::styled(text.to_string(), syntect_to_ratatui_style(style))
                    })
                    .collect();
                lines.push(Line::from(spans));
            }
            Err(_) => {
                lines.push(Line::from(Span::styled(line.to_string(), fallback_style)));
            }
        }
    }

    lines
}

/// Convert syntect style to ratatui style
fn syntect_to_ratatui_style(style: SynStyle) -> Style {
    let fg = rgb(style.foreground.r, style.foreground.g, style.foreground.b);
    Style::default().fg(fg)
}

/// Highlight a single line of code (for diff display)
/// Returns styled spans for the line, or None if highlighting fails
/// `ext` is the file extension (e.g., "rs", "py", "js")
pub fn highlight_line(code: &str, ext: Option<&str>) -> Vec<Span<'static>> {
    let syntax = ext
        .and_then(|e| SYNTAX_SET.find_syntax_by_extension(e))
        .or_else(|| ext.and_then(|e| SYNTAX_SET.find_syntax_by_token(e)))
        .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());

    let theme = THEME_SET
        .themes
        .get("base16-ocean.dark")
        .or_else(|| THEME_SET.themes.get("base16-ocean"))
        .unwrap_or(&THEME_SET.themes["base16-ocean.dark"]);
    let mut highlighter = HighlightLines::new(syntax, theme);

    match highlighter.highlight_line(code, &SYNTAX_SET) {
        Ok(ranges) => ranges
            .into_iter()
            .map(|(style, text)| Span::styled(text.to_string(), syntect_to_ratatui_style(style)))
            .collect(),
        Err(_) => {
            vec![Span::raw(code.to_string())]
        }
    }
}

/// Highlight a full file and return spans for specific line numbers (1-indexed)
/// Used for comparison logging with single-line approach
pub fn highlight_file_lines(
    content: &str,
    ext: Option<&str>,
    line_numbers: &[usize],
) -> Vec<(usize, Vec<Span<'static>>)> {
    let syntax = ext
        .and_then(|e| SYNTAX_SET.find_syntax_by_extension(e))
        .or_else(|| ext.and_then(|e| SYNTAX_SET.find_syntax_by_token(e)))
        .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());

    let theme = THEME_SET
        .themes
        .get("base16-ocean.dark")
        .or_else(|| THEME_SET.themes.get("base16-ocean"))
        .unwrap_or(&THEME_SET.themes["base16-ocean.dark"]);
    let mut highlighter = HighlightLines::new(syntax, theme);

    let mut results = Vec::new();
    let lines: Vec<&str> = content.lines().collect();

    for (i, line) in lines.iter().enumerate() {
        let line_num = i + 1; // 1-indexed
        if let Ok(ranges) = highlighter.highlight_line(line, &SYNTAX_SET)
            && line_numbers.contains(&line_num)
        {
            let spans: Vec<Span<'static>> = ranges
                .into_iter()
                .map(|(style, text)| {
                    Span::styled(text.to_string(), syntect_to_ratatui_style(style))
                })
                .collect();
            results.push((line_num, spans));
        }
    }

    results
}

/// Placeholder for code blocks that are not visible
/// Used by lazy rendering to avoid highlighting off-screen code
pub(super) fn placeholder_code_block(code: &str, lang: Option<&str>) -> Vec<Line<'static>> {
    let line_count = code.lines().count();
    let lang_str = lang.unwrap_or("code");

    // Return placeholder lines that will be replaced when visible
    vec![Line::from(Span::styled(
        format!("  [{} block: {} lines]", lang_str, line_count),
        Style::default().fg(md_dim_color()).italic(),
    ))]
}

/// Check if two ranges overlap
pub(super) fn ranges_overlap(a: std::ops::Range<usize>, b: std::ops::Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}
