export type SessionCopyResult = 'copied' | 'empty' | 'clipboard-failed' | 'export-failed';

/** Keep engine failures distinct from clipboard failures so both offer useful recovery. */
export async function copySessionMarkdown(
  loadMarkdown: () => Promise<string>,
  copy: (markdown: string) => Promise<boolean>,
): Promise<SessionCopyResult> {
  let markdown: string;
  try {
    markdown = await loadMarkdown();
  } catch {
    return 'export-failed';
  }
  if (!markdown.trim()) return 'empty';
  try {
    return await copy(markdown) ? 'copied' : 'clipboard-failed';
  } catch {
    return 'clipboard-failed';
  }
}
