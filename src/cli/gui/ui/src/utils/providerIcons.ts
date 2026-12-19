/**
 * Provider logos for Settings.
 *
 * The SVGs live in src/assets/providers and are drawn as CSS masks, so they follow the text colour in
 * both themes. `?no-inline` keeps them as separate files: they cost nothing at startup and are only
 * fetched when a provider row that uses one is rendered. (They are never loaded from a CDN: the app's
 * CSP allows only 'self' and data: images.)
 */
const files = import.meta.glob('../assets/providers/*.svg', {
  query: '?no-inline',
  import: 'default',
  eager: true,
}) as Record<string, string>;

const urlBySlug = new Map<string, string>(
  Object.entries(files).map(([path, url]) => [path.split('/').pop()!.replace(/\.svg$/, ''), url]),
);

/** Backend provider id -> icon file name. Ids with no entry get the initial-letter fallback. */
const SLUG_BY_PROVIDER: Record<string, string> = {
  claude: 'claude',
  'anthropic-api': 'anthropic',
  openai: 'openai',
  'openai-api': 'openai',
  gemini: 'gemini',
  'gemini-api': 'gemini',
  antigravity: 'gemini',
  google: 'google',
  azure: 'azure',
  bedrock: 'bedrock',
  copilot: 'githubcopilot',
  cursor: 'cursor',
  ollama: 'ollama',
  lmstudio: 'lmstudio',
  mistral: 'mistral',
  perplexity: 'perplexity',
  groq: 'groq',
  deepseek: 'deepseek',
  xai: 'xai',
  huggingface: 'huggingface',
  togetherai: 'together',
  fireworks: 'fireworks',
  deepinfra: 'deepinfra',
  nebius: 'nebius',
  'nvidia-nim': 'nvidia',
  cerebras: 'cerebras',
  openrouter: 'openrouter',
  moonshotai: 'moonshot',
  kimi: 'kimi',
  zai: 'zai',
  minimax: 'minimax',
  'alibaba-coding-plan': 'alibaba',
  baseten: 'baseten',
  muse: 'muse',
  opencode: 'opencode',
  'opencode-go': 'opencode',
  gmicloud: 'gmicloud',
  chutes: 'chutes',
  '302ai': 'ai302',
  musecode: 'muse',
};

const brandUrl: string = (Object.values(
  import.meta.glob('../assets/brand/alphacode.svg', { query: '?no-inline', import: 'default', eager: true }),
) as string[])[0];

/** Providers that are Alphacode's own: they show the full-colour application icon instead of a mask. */
const OWN_PROVIDERS = new Set(['alphacode', 'alphacloud', 'alphacloud']);

export function providerBrandUrl(providerId: string | undefined | null): string | undefined {
  return providerId && OWN_PROVIDERS.has(providerId.toLowerCase()) ? brandUrl : undefined;
}

export function providerIconUrl(providerId: string | undefined | null): string | undefined {
  if (!providerId) return undefined;
  const id = providerId.toLowerCase();
  // An id with no logo of its own borrows the one for the name before its first "-"
  // (openai-compatible -> openai, agentrouter-anthropic -> agentrouter).
  const slug = SLUG_BY_PROVIDER[id] ?? SLUG_BY_PROVIDER[id.split('-')[0]];
  return slug ? urlBySlug.get(slug) : undefined;
}
