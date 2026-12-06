/**
 * Folders the user removed from the sidebar's list.
 *
 * "Remove from list" used to drop only the saved/pinned entry, but the sidebar also builds a folder for
 * every chat that lives in it, so the folder came straight back and the action looked broken. Removed
 * folders are remembered here (per browser profile) and skipped when the list is built. Nothing is
 * deleted: the chats stay on disk, and opening the folder again shows it.
 */
const STORAGE_KEY = 'alphacode.gui.hiddenWorkspaces';
const MAX_HIDDEN = 200;

export function parseHiddenWorkspaces(raw: string | null): string[] {
  if (!raw) return [];
  try {
    const value: unknown = JSON.parse(raw);
    if (!Array.isArray(value)) return [];
    return value.filter((item): item is string => typeof item === 'string' && item.trim() !== '').slice(-MAX_HIDDEN);
  } catch {
    return [];
  }
}

export function loadHiddenWorkspaces(): string[] {
  try {
    return parseHiddenWorkspaces(localStorage.getItem(STORAGE_KEY));
  } catch {
    return [];
  }
}

export function saveHiddenWorkspaces(paths: string[]): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(paths.slice(-MAX_HIDDEN)));
  } catch {
    // Storage unavailable or full: the list simply comes back after a restart.
  }
}
