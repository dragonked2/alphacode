/**
 * Per-workspace chat selection and navigation helpers, kept free of React so
 * every transition rule can be unit tested directly.
 */

export interface WorkspaceChatRef {
  id: string;
  workingDir?: string;
  timestamp: number;
  isLive?: boolean;
  activity?: 'working' | 'attention';
  messages?: readonly unknown[];
}

export const MAX_WORKSPACE_CHAT_ENTRIES = 48;

export function normalizeWorkspaceKey(pathStr?: string | null): string {
  const trimmed = (pathStr || '').trim();
  if (!trimmed) return '';
  let clean = trimmed.replace(/[\\/]+$/, '');
  if (/^[a-zA-Z]:$/.test(clean)) {
    clean = `${clean}\\`;
  } else if (!clean && /^[\\/]+$/.test(trimmed)) {
    clean = '/';
  }
  const isWindowsPath =
    /^[a-zA-Z]:[\\/]/.test(clean) ||
    clean.includes('\\') ||
    (typeof navigator !== 'undefined' && /win/i.test(navigator.platform || navigator.userAgent));
  if (isWindowsPath) {
    clean = clean.replace(/\//g, '\\').toLowerCase();
  }
  return clean;
}

export function getLastChatForWorkspace(
  map: Readonly<Record<string, string>>,
  workspaceDir?: string | null,
): string | null {
  const targetKey = normalizeWorkspaceKey(workspaceDir);
  if (!targetKey) return null;
  for (const [ws, chatId] of Object.entries(map)) {
    if (normalizeWorkspaceKey(ws) === targetKey && chatId && chatId !== '__companion__') {
      return chatId;
    }
  }
  return null;
}

export function setLastChatForWorkspace(
  map: Readonly<Record<string, string>>,
  workspaceDir: string | undefined | null,
  chatId: string | undefined | null,
): Record<string, string> {
  const ws = (workspaceDir || '').trim();
  const id = (chatId || '').trim();
  const targetKey = normalizeWorkspaceKey(ws);
  if (!targetKey || !id || id === '__companion__') return { ...map };

  const next: Record<string, string> = {};
  for (const [existingWs, existingId] of Object.entries(map)) {
    if (normalizeWorkspaceKey(existingWs) !== targetKey && existingId && existingId !== '__companion__') {
      next[existingWs] = existingId;
    }
  }
  next[ws] = id;

  const keys = Object.keys(next);
  if (keys.length <= MAX_WORKSPACE_CHAT_ENTRIES) return next;
  const trimmed: Record<string, string> = {};
  for (const key of keys.slice(keys.length - MAX_WORKSPACE_CHAT_ENTRIES)) {
    trimmed[key] = next[key];
  }
  return trimmed;
}

export function removeWorkspaceFromLastChatMap(
  map: Readonly<Record<string, string>>,
  workspaceDir: string,
): Record<string, string> {
  const targetKey = normalizeWorkspaceKey(workspaceDir);
  if (!targetKey) return { ...map };
  const next: Record<string, string> = {};
  for (const [ws, chatId] of Object.entries(map)) {
    if (normalizeWorkspaceKey(ws) !== targetKey) next[ws] = chatId;
  }
  return next;
}

export function removeChatIdFromLastChatMap(
  map: Readonly<Record<string, string>>,
  chatId: string,
): Record<string, string> {
  const next: Record<string, string> = {};
  for (const [ws, storedId] of Object.entries(map)) {
    if (storedId !== chatId) next[ws] = storedId;
  }
  return next;
}

/**
 * Choose which chat should become active when the user switches to `workspaceDir`:
 * 1. The last chat remembered for this workspace (if still present and belonging to it).
 * 2. Otherwise the most recently active chat in this workspace.
 * 3. `null` when this workspace has no chats yet (caller opens a fresh workspace draft).
 */
export function selectChatForWorkspace(opts: {
  workspaceDir: string;
  chats: readonly WorkspaceChatRef[];
  lastChatByWorkspace: Readonly<Record<string, string>>;
  deletedIds?: ReadonlySet<string>;
  storedIds?: ReadonlySet<string>;
}): string | null {
  const targetKey = normalizeWorkspaceKey(opts.workspaceDir);
  if (!targetKey) return null;

  const eligible = opts.chats.filter(chat => {
    if (!chat.id || chat.id === '__companion__') return false;
    if (opts.deletedIds?.has(chat.id)) return false;
    if (normalizeWorkspaceKey(chat.workingDir) !== targetKey) return false;
    if (opts.storedIds && !opts.storedIds.has(chat.id) && !(chat.messages && chat.messages.length > 0)) {
      return false;
    }
    return true;
  });

  if (eligible.length === 0) return null;

  const remembered = getLastChatForWorkspace(opts.lastChatByWorkspace, opts.workspaceDir);
  if (remembered && eligible.some(chat => chat.id === remembered)) {
    return remembered;
  }

  let best = eligible[0];
  for (let i = 1; i < eligible.length; i++) {
    const candidate = eligible[i];
    if ((candidate.timestamp || 0) > (best.timestamp || 0)) {
      best = candidate;
    } else if ((candidate.timestamp || 0) === (best.timestamp || 0)) {
      const candidatePriority = candidate.activity ? 2 : candidate.isLive ? 1 : 0;
      const bestPriority = best.activity ? 2 : best.isLive ? 1 : 0;
      if (candidatePriority > bestPriority) best = candidate;
    }
  }
  return best.id;
}

/**
 * Any saved or background-parked chat that is not currently the backend's
 * owned session must be resumed through `resume_chat` so the bridge adopts
 * its live worker (or loads it from disk) and syncs `active_workspace`.
 */
export function needsBackendResume(opts: {
  chatId: string;
  ownedSessionId: string;
}): boolean {
  const id = opts.chatId.trim();
  if (!id || id === '__companion__') return false;
  return id !== opts.ownedSessionId.trim();
}

export function workspaceActivityCounts(
  chats: readonly { activity?: 'working' | 'attention' }[],
): { working: number; attention: number } {
  let working = 0;
  let attention = 0;
  for (const chat of chats) {
    if (chat.activity === 'working') working++;
    else if (chat.activity === 'attention') attention++;
  }
  return { working, attention };
}
