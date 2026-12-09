/** The model the user last picked, so it follows them from chat to chat instead of snapping back to the default. */

const KEY = 'alphacode.gui.preferredModel';

export interface PreferredModel {
  model: string;
  route?: { provider: string; method: string };
}

export function loadPreferredModel(storage: Pick<Storage, 'getItem'> | undefined): PreferredModel | null {
  try {
    const raw = storage?.getItem(KEY);
    if (!raw) return null;
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== 'object') return null;
    const { model, route } = value as { model?: unknown; route?: { provider?: unknown; method?: unknown } };
    if (typeof model !== 'string' || !model.trim()) return null;
    const out: PreferredModel = { model };
    if (route && typeof route.provider === 'string' && typeof route.method === 'string') {
      out.route = { provider: route.provider, method: route.method };
    }
    return out;
  } catch {
    return null;
  }
}

export function savePreferredModel(storage: Pick<Storage, 'setItem'> | undefined, pick: PreferredModel): void {
  try {
    storage?.setItem(KEY, JSON.stringify(pick));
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
