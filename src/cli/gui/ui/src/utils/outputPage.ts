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
