import type { ModelInfo, ModelOption, ModelRouteOption } from '../services/bridge';

export interface ModelChoice {
  key: string;
  id: string;
  name: string;
  label: string;
  provider: string;
  route?: ModelRouteOption;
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
    const routes: Array<ModelRouteOption | undefined> = option.routes?.length ? option.routes : [undefined];
    for (const route of routes) {
      const provider = route?.provider || option.provider || '';
      const key = JSON.stringify([id, provider, route?.method || '']);
      if (seen.has(key)) continue;
      seen.add(key);
      const showMethod = route && option.routes!.some(other => other !== route && other.provider === route.provider);
      choices.push({ key, id, name, label: route && showMethod ? `${name} (${route.method})` : name, provider, route });
    }
  }
  return choices;
}
