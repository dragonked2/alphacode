/** Find the first @ in the current token without rescanning the whole draft. */
export function mentionStart(text: string, cursor: number): number {
  if (!Number.isInteger(cursor) || cursor < 0 || cursor > text.length) return -1;
  let start = -1;
  for (let i = cursor - 1; i >= 0; i--) {
    if (/\s/.test(text[i])) break;
    if (text[i] === '@') start = i;
  }
  return start;
}

/** Replace only the mention immediately before a UTF-16 textarea caret. */
export function insertFileMention(text: string, cursor: number, path: string): { text: string; caret: number } | null {
  const start = mentionStart(text, cursor);
  if (start < 0) return null;
  const replaced = text.slice(0, start) + '@' + path + ' ';
  return { text: replaced + text.slice(cursor), caret: replaced.length };
}
