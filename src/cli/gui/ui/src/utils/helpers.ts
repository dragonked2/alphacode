import { clsx } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs: Parameters<typeof clsx>) {
  return twMerge(clsx(inputs));
}

/** Detect if a string contains Arabic characters */
export function isRTLText(text: string): boolean {
  return /[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/.test(text);
}

/** Format timestamp to readable string */
export function formatTime(ts: number): string {
  const d = new Date(ts);
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

/** Truncate string with ellipsis */
export function truncate(s: string, max = 50): string {
  return s.length <= max ? s : s.slice(0, max - 1) + '…';
}

/** Extract a useful message from native and bridge-shaped rejected values. */
export function errorMessage(error: unknown, fallback: string): string {
  if (error == null) return fallback;
  if (error instanceof Error) return error.message.trim() ? error.message : fallback;
  if (typeof error === 'string' && error.trim()) return error;
  if (error && typeof error === 'object') {
    const value = error as Record<string, unknown>;
    for (const key of ['message', 'detail', 'error', 'reason']) {
      const message = value[key];
      if (typeof message === 'string' && message.trim()) return message;
    }
  }
  const rendered = String(error);
  return rendered !== '[object Object]' && rendered.trim() ? rendered : fallback;
}

/** Copy text reliably in both WebView2 and standard browsers. */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (!text) return false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall back to execCommand below when clipboard API is restricted
  }
  const previous = document.activeElement;
  const selection = window.getSelection();
  const ranges = selection
    ? Array.from({ length: selection.rangeCount }, (_, index) => selection.getRangeAt(index).cloneRange())
    : [];
  const textarea = document.createElement('textarea');
  try {
    textarea.value = text;
    textarea.style.position = 'fixed';
    textarea.style.left = '-9999px';
    textarea.style.top = '0';
    textarea.setAttribute('readonly', 'true');
    document.body.appendChild(textarea);
    textarea.select();
    const ok = document.execCommand('copy');
    return ok;
  } catch {
    return false;
  } finally {
    textarea.remove();
    try {
      if (previous instanceof HTMLElement && previous.isConnected) {
        previous.focus({ preventScroll: true });
      }
      if (selection && ranges.length) {
        selection.removeAllRanges();
        for (const range of ranges) selection.addRange(range);
      }
    } catch {
      // A view may disappear while the clipboard operation is completing.
    }
  }
}
