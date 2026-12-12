/**
 * Composer draft persistence, kept free of React so it can be unit tested.
 *
 * Drafts used to live only in Composer state, so an accidental unmount,
 * a webview reload, or an app restart silently destroyed an unsent message.
 * They are now mirrored to sessionStorage (per-window, cleared when the
 * window closes — drafts are working state, not documents) under one key.
 * Every storage touch is guarded: a webview that denies storage must never
 * break typing.
 */

export const DRAFT_STORAGE_KEY = 'alphacode:composer-drafts:v1';
export const MAX_DRAFTS = 50;

export interface DraftStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

/** Parse a stored payload, keeping only string drafts. Never throws. */
export function parseDrafts(raw: string | null): Record<string, string> {
  if (!raw) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const drafts: Record<string, string> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === 'string' && value) drafts[key] = value;
    }
    return pruneDrafts(drafts);
  } catch {
    return {};
  }
}

/** Keep at most MAX_DRAFTS entries, dropping the oldest insertions first. */
export function pruneDrafts(drafts: Record<string, string>): Record<string, string> {
  const keys = Object.keys(drafts);
  if (keys.length <= MAX_DRAFTS) return drafts;
  const next: Record<string, string> = {};
  for (const key of keys.slice(keys.length - MAX_DRAFTS)) next[key] = drafts[key];
  return next;
}

/**
 * Return a new drafts map with `key` set to `value` (or removed when the
 * value is empty), matching the composer's previous in-memory semantics.
 */
export function setDraft(
  drafts: Record<string, string>,
  key: string,
  value: string,
): Record<string, string> {
  if ((drafts[key] || '') === value) return drafts;
  const next = { ...drafts };
  delete next[key];
  if (value) next[key] = value;
  return pruneDrafts(next);
}

export function loadDrafts(storage: DraftStorage | null | undefined): Record<string, string> {
  if (!storage) return {};
  try {
    return parseDrafts(storage.getItem(DRAFT_STORAGE_KEY));
  } catch {
    return {};
  }
}

export function saveDrafts(
  storage: DraftStorage | null | undefined,
  drafts: Record<string, string>,
): boolean {
  if (!storage) return false;
  try {
    if (Object.keys(drafts).length === 0) storage.removeItem(DRAFT_STORAGE_KEY);
    else storage.setItem(DRAFT_STORAGE_KEY, JSON.stringify(pruneDrafts(drafts)));
    return true;
  } catch {
    // Quota exceeded or storage denied. Leave the last good copy intact.
    return false;
  }
}

export function sessionDraftStorage(): DraftStorage | null {
  try {
    return typeof window !== 'undefined' ? window.sessionStorage : null;
  } catch {
    return null;
  }
}

export interface PromptHistoryItem {
  key: string;
  text: string;
}

/** Bound the whole window, including huge pasted prompts. Never truncate
 * a recalled prompt, as sending a partial instruction can change its meaning. */
export function recordPrompt(history: PromptHistoryItem[], key: string, text: string): PromptHistoryItem[] {
  const limit = 1024 * 1024;
  if (!text || text.length > limit) return history;
  const next = [{ key, text }];
  let size = text.length;
  for (let i = history.length - 1; i >= 0 && next.length < 200; i--) {
    const entry = history[i];
    if (entry.key === key && entry.text === text) continue;
    if (size + entry.text.length > limit) continue;
    size += entry.text.length;
    next.push(entry);
  }
  return next.reverse();
}

/** A late acknowledgement must not erase edits made while awaiting it. */
export function acknowledgeDraft(
  drafts: Record<string, string>, key: string, submitted: string,
): Record<string, string> {
  return drafts[key] === submitted ? setDraft(drafts, key, '') : drafts;
}

export function removeSubmittedFiles<T extends { id: string }>(current: T[], sent: T[]): T[] {
  if (!sent.length || !current.length) return current;
  const ids = new Set(sent.map(file => file.id));
  return current.filter(file => !ids.has(file.id));
}
