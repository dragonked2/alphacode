/** Replace only the mention immediately before a UTF-16 textarea caret. */
export function insertFileMention(text: string, cursor: number, path: string): { text: string; caret: number } | null {
  if (!Number.isInteger(cursor) || cursor < 0 || cursor > text.length) return null;
  const prefix = text.slice(0, cursor);
  if (!/@([^\s]*)$/.test(prefix)) return null;
  // A callback keeps dollar signs and backslashes in filenames literal.
  const replaced = prefix.replace(/@([^\s]*)$/, () => `@${path} `);
  return { text: replaced + text.slice(cursor), caret: replaced.length };
}
