/**
 * The model the user last picked, tracked per workspace with a global fallback
 * so each project remembers its own preferred model (while new folders inherit
 * the user's most recent pick instead of snapping back to the default).
 */

const KEY = 'alphacode.gui.preferredModel';
const BY_WORKSPACE_KEY = 'alphacode.gui.preferredModelByWorkspace';
const MAX_WORKSPACE_MODELS = 32;

export interface PreferredModel {
  model: string;
  route?: { provider: string; method: string };
}

function normalizeModelWorkspaceKey(workspaceKey?: string | null): string {
  const trimmed = (workspaceKey || '').trim();
  if (!trimmed) return '';
  let clean = trimmed.replace(/[\\/]+$/, '');
  if (/^[a-zA-Z]:$/.test(clean)) clean = `${clean}\\`;
  else if (!clean && /^[\\/]+$/.test(trimmed)) clean = '/';
  if (/^[a-zA-Z]:[\\/]/.test(clean) || clean.includes('\\')) {
    clean = clean.replace(/\//g, '\\').toLowerCase();
  }
  return clean;
}

function parsePreferredModel(value: unknown): PreferredModel | null {
  if (!value || typeof value !== 'object') return null;
  const { model, route } = value as { model?: unknown; route?: { provider?: unknown; method?: unknown } };
  if (typeof model !== 'string' || !model.trim()) return null;
  const out: PreferredModel = { model };
  if (route && typeof route.provider === 'string' && typeof route.method === 'string') {
    out.route = { provider: route.provider, method: route.method };
  }
  return out;
}

function loadWorkspaceModelMap(
  storage: Pick<Storage, 'getItem'> | undefined,
): Record<string, PreferredModel> {
  try {
    const raw = storage?.getItem(BY_WORKSPACE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const out: Record<string, PreferredModel> = {};
    for (const [k, v] of Object.entries(parsed)) {
      const wsKey = normalizeModelWorkspaceKey(k);
      const model = parsePreferredModel(v);
      if (wsKey && model) out[wsKey] = model;
    }
    return out;
  } catch {
    return {};
  }
}

export function loadPreferredModel(
  storage: Pick<Storage, 'getItem'> | undefined,
  workspaceKey?: string | null,
): PreferredModel | null {
  try {
    const wsKey = normalizeModelWorkspaceKey(workspaceKey);
    if (wsKey) {
      const byWs = loadWorkspaceModelMap(storage);
      if (byWs[wsKey]) return byWs[wsKey];
    }
    const raw = storage?.getItem(KEY);
    if (!raw) return null;
    return parsePreferredModel(JSON.parse(raw));
  } catch {
    return null;
  }
}

export function savePreferredModel(
  storage: Pick<Storage, 'setItem'> & Partial<Pick<Storage, 'getItem'>> | undefined,
  pick: PreferredModel,
  workspaceKey?: string | null,
): void {
  try {
    storage?.setItem(KEY, JSON.stringify(pick));
    const wsKey = normalizeModelWorkspaceKey(workspaceKey);
    if (wsKey && storage?.setItem) {
      const map = storage.getItem ? loadWorkspaceModelMap({ getItem: storage.getItem.bind(storage) }) : {};
      delete map[wsKey];
      map[wsKey] = pick;
      const keys = Object.keys(map);
      const pruned: Record<string, PreferredModel> = {};
      for (const key of keys.slice(Math.max(0, keys.length - MAX_WORKSPACE_MODELS))) {
        pruned[key] = map[key];
      }
      storage.setItem(BY_WORKSPACE_KEY, JSON.stringify(pruned));
    }
  } catch {
    // Private mode or full storage: the choice then lasts only for this chat, as before.
  }
}

/** Whether a chat that reports `current` should be moved to the user's preferred model. */
export function needsPreferredModel(
  preferred: PreferredModel | null,
  current: string,
  available: readonly string[],
): boolean {
  if (!preferred || !current.trim() || preferred.model === current) return false;
  // Only move to a model this chat can actually serve; otherwise leave its own choice alone.
  return available.includes(preferred.model);
}
