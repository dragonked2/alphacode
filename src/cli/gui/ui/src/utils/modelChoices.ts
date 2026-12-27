import type { ModelInfo, ModelOption, ModelRouteOption } from '../services/bridge';

export interface ModelChoice {
  key: string;
  id: string;
  name: string;
  label: string;
  provider: string;
  route?: ModelRouteOption;
  /** Capability badges (vision/tools/reasoning/local/context), when the
   *  platform catalog knows this model. Empty when unknown — the picker
   *  shows nothing rather than guessing. */
  badges: string[];
}

const BADGE_SHAPE = /^(local|vision|tools|reasoning|audio|pdf|structured|\d+(\.\d+)?[kM]? ctx)$/;

/** Keep only well-formed badge strings from the bridge payload. */
export function sanitizeModelBadges(badges: unknown): string[] {
  if (!Array.isArray(badges)) return [];
  const out: string[] = [];
  for (const badge of badges) {
    if (typeof badge !== 'string') continue;
    const trimmed = badge.trim().toLowerCase();
    if (BADGE_SHAPE.test(trimmed) && !out.includes(trimmed)) out.push(trimmed);
    if (out.length >= 5) break;
  }
  return out;
}

/** Share provider/auth-route choices between the composer and settings. */
export function buildModelChoices(info: ModelInfo): ModelChoice[] {
  const catalog: ModelOption[] = info.modelOptions?.length ? info.modelOptions : info.models.map(id => ({ id }));
  const choices: ModelChoice[] = [];
  const seen = new Set<string>();
  for (const option of catalog) {
    const id = option.id.trim();
    if (!id) continue;
    const name = option.name || id;
    const badges = sanitizeModelBadges(option.badges);
    const routes: Array<ModelRouteOption | undefined> = option.routes?.length ? option.routes : [undefined];
    for (const route of routes) {
      const provider = route?.provider || option.provider || '';
      const key = JSON.stringify([id, provider, route?.method || '']);
      if (seen.has(key)) continue;
      seen.add(key);
      const showMethod = route && option.routes!.some(other => other !== route && other.provider === route.provider);
      choices.push({ key, id, name, label: route && showMethod ? `${name} (${route.method})` : name, provider, route, badges });
    }
  }
  return choices;
}

/** Normalize for search comparison: lowercase alphanumerics only, so
 *  `provider-a`, `Provider A`, and `providera` are the same key and a
 *  concatenated query matches a segmented model id as a subsequence. */
export function modelSearchKey(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9]/g, '');
}

function isSubsequence(needle: string, haystack: string): boolean {
  let i = 0;
  for (const ch of haystack) {
    if (ch === needle[i]) i += 1;
    if (i === needle.length) return true;
  }
  return needle.length === 0;
}

const EFFORT_TOKENS = new Set(['none', 'minimal', 'low', 'med', 'medium', 'high', 'xhigh', 'max']);

/** Provider identities a choice can be scoped by (provider label and
 *  route method/profile stay distinct; either may scope). */
function providerKeys(choice: ModelChoice): string[] {
  const keys = [modelSearchKey(choice.provider), modelSearchKey(choice.route?.method || '')];
  const profile = choice.route?.method?.split(':')[1];
  if (profile) keys.push(modelSearchKey(profile));
  return keys.filter(Boolean);
}

/** The provider scope named by a query, if any. Exact/prefix match only —
 *  never fuzzy, so naming one provider cannot list another's models. */
export function modelSearchScope(choices: ModelChoice[], query: string): string | null {
  const tokens = query.trim().split(/\s+/).filter(Boolean);
  for (let i = 0; i < tokens.length; i += 1) {
    const key = modelSearchKey(tokens[i]);
    if (!key) continue;
    // Exact provider names scope anywhere; prefix scoping only for the
    // first token, so a model token like `pro` cannot scope by accident.
    const hit = choices.some(choice =>
      providerKeys(choice).some(known => known === key || (i === 0 && key.length >= 3 && known.startsWith(key))));
    if (hit) return key;
  }
  return null;
}

/**
 * Search model choices with provider scoping and multi-token AND
 * semantics: a token naming a provider restricts results to that
 * provider, an effort token filters variants, remaining tokens must all
 * match the model name/id (concatenated queries match segmented ids).
 * Effort variants collapse to one row unless an effort is queried;
 * `:batch` variants hide unless queried. Configured custom-provider
 * routes rank above generic catalog routes.
 */
export function searchModelChoices(choices: ModelChoice[], query: string): ModelChoice[] {
  const tokens = query.trim().split(/\s+/).filter(Boolean);
  if (!tokens.length) return choices;
  const scope = modelSearchScope(choices, query);
  let effort: string | null = null;
  const modelTokens: string[] = [];
  for (const token of tokens) {
    const key = modelSearchKey(token);
    if (scope && key === scope) continue;
    if (!effort && EFFORT_TOKENS.has(key)) { effort = key === 'med' ? 'medium' : key; continue; }
    modelTokens.push(token);
  }
  const wantsBatch = modelTokens.some(token => modelSearchKey(token).includes('batch'));
  const scored: Array<{ choice: ModelChoice; score: number }> = [];
  for (const choice of choices) {
    if (scope && !providerKeys(choice).some(known => known === scope || (scope.length >= 3 && known.startsWith(scope)))) continue;
    const nameKey = modelSearchKey(`${choice.name} ${choice.id}`);
    let score = 0;
    let matched = true;
    for (const token of modelTokens) {
      const key = modelSearchKey(token);
      if (key && isSubsequence(key, nameKey)) score += 120 + key.length * 4;
      else if (choice.label.toLowerCase().includes(token.toLowerCase())) score += 80;
      else { matched = false; break; }
    }
    if (!matched) continue;
    if (choice.route?.method?.startsWith('openai-compatible:')) score += 40;
    scored.push({ choice, score });
  }
  scored.sort((a, b) => b.score - a.score || a.choice.label.localeCompare(b.choice.label));
  let out = scored.map(entry => entry.choice);
  if (!wantsBatch && out.some(choice => !choice.id.includes(':batch'))) {
    out = out.filter(choice => !choice.id.includes(':batch'));
  }
  if (!effort) {
    const seen = new Set<string>();
    out = out.filter(choice => {
      const base = choice.id.replace(/\s*\((none|minimal|low|med|medium|high|xhigh|max)\)$/i, '');
      const key = JSON.stringify([base, choice.provider, choice.route?.method || '']);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  } else {
    out = out.filter(choice =>
      choice.id.toLowerCase().includes(`(${effort})`) || choice.label.toLowerCase().includes(`(${effort})`));
  }
  return out;
}
