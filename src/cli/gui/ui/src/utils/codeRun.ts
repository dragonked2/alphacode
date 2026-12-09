/** Helpers for the Run button on shell code blocks in a reply. */

const SHELL_LANGS = new Set([
  'bash', 'sh', 'shell', 'zsh', 'fish', 'console', 'terminal', 'shell-session', 'shellsession',
  'powershell', 'pwsh', 'ps1', 'ps', 'cmd', 'bat', 'batch',
]);

export function isRunnableLang(lang: string): boolean {
  return SHELL_LANGS.has(lang.trim().toLowerCase());
}

/**
 * The command a shell block would run. A transcript-style block ("$ npm test") has its prompts
 * removed; blank lines and trailing whitespace are trimmed. Returns '' when nothing is runnable.
 */
export function commandToRun(code: string): string {
  const lines = code.replace(/\r\n/g, '\n').split('\n');
  const meaningful = lines.filter(line => line.trim() !== '');
  const prompted = meaningful.length > 0 && meaningful.every(line => /^\s*[$>] /.test(line));
  const cleaned = prompted ? lines.map(line => line.replace(/^\s*[$>] /, '')) : lines;
  return cleaned.join('\n').trim();
}

export function formatRunDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '';
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
}

/** A block this long starts collapsed so one big listing doesn't push the conversation away. */
export const CODE_COLLAPSE_LINES = 24;
export const CODE_COLLAPSED_PREVIEW_LINES = 12;
