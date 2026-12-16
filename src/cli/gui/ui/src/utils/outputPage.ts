/** Offsets are derived independently so jumping to the end of a large
 * log never requires indexing or splitting all the preceding lines. */
export const OUTPUT_PAGE_SIZE = 24 * 1024;

function boundary(text: string, offset: number): number {
  if (offset <= 0) return 0;
  if (offset >= text.length) return text.length;
  const lookback = text.slice(offset - 512, offset);
  const newline = lookback.lastIndexOf('\n');
  if (newline >= 0) return offset - lookback.length + newline + 1;
  const next = text.charCodeAt(offset);
  // Keep CRLF and UTF-16 surrogate pairs on the same page.
  if ((next === 10 && text.charCodeAt(offset - 1) === 13)
      || (next >= 0xdc00 && next <= 0xdfff)) return offset - 1;
  return offset;
}

export function outputPage(text: string, requested: number | 'last') {
  const count = Math.max(1, Math.ceil(text.length / OUTPUT_PAGE_SIZE));
  const index = requested === 'last' ? count - 1 : Math.max(0, Math.min(requested, count - 1));
  const start = boundary(text, index * OUTPUT_PAGE_SIZE);
  const end = boundary(text, (index + 1) * OUTPUT_PAGE_SIZE);
  return { count, index, content: text.slice(start, end) };
}

/** Search on demand. Keep only the current offset, even for common strings
 * in very large logs. The previous/next buttons wrap at the document ends. */
export function findOutput(text: string, query: string, current: number | null, backwards: boolean) {
  if (!query) return null;
  let offset = backwards
    ? current === 0 ? -1 : text.lastIndexOf(query, current === null ? text.length : current - 1)
    : text.indexOf(query, current === null ? 0 : current + 1);
  const wrapped = offset < 0 && current !== null;
  if (wrapped) offset = backwards ? text.lastIndexOf(query) : text.indexOf(query);
  if (offset < 0) return null;
  return { offset, page: outputPageAt(text, offset), wrapped };
}

/** A line near the end of a growing page can migrate when the next page
 * appears. Keep the selected offset stable without scanning the log again. */
export function outputPageAt(text: string, offset: number): number {
  const page = Math.floor(offset / OUTPUT_PAGE_SIZE);
  return offset >= boundary(text, (page + 1) * OUTPUT_PAGE_SIZE) ? page + 1 : page;
}

export function outputHighlight(text: string, page: number, offset: number, query: string) {
  const start = boundary(text, page * OUTPUT_PAGE_SIZE);
  const end = boundary(text, (page + 1) * OUTPUT_PAGE_SIZE);
  if (!query || offset < start || offset >= end || !text.startsWith(query, offset)) return null;
  // A hit can straddle a page break. Extend this view just far enough
  // to show the full hit without shifting the regular paging boundaries.
  return { before: text.slice(start, offset), after: text.slice(offset + query.length, end) };
}
