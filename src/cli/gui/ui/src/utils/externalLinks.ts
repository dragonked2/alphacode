/** Only explicit browser/mail/phone destinations may leave the workspace. */
export function safeExternalUrl(value: string): string | null {
  try {
    const url = new URL(value);
    return ['http:', 'https:', 'mailto:', 'tel:'].includes(url.protocol) ? url.href : null;
  } catch {
    return null;
  }
}

export function openExternalLink(value: string): void {
  const url = safeExternalUrl(value);
  if (url) window.open(url, '_blank', 'noopener,noreferrer');
}

/** File references stay within the explorer's existing workspace path checks. */
export function workspaceFileDestination(value: string): string | null {
  try {
    let path = decodeURIComponent(value).trim();
    if (!path || /[\x00-\x1f\x7f]/.test(path) || path.startsWith('#') || /^(?:\/\/|\\\\)/.test(path)) return null;
    if (/^[a-z][a-z0-9+.-]*:/i.test(path) && !/^[a-z]:[\\/]/i.test(path)) return null;
    path = path.replace(/#L\d+(?:-L?\d+)?$/i, '').replace(/:\d+(?::\d+)?$/, '');
    return path || null;
  } catch {
    return null;
  }
}
