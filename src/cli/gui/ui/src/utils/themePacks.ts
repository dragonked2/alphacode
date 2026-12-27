// GUI theme packs. `dark`/`light` are the built-in GUI themes; the rest
// are the accessibility packs from the platform layer
// (`alphacode_platform::themes_accessibility`), delivered to the GUI as
// CSS-variable payloads on `config_get` (`display.theme_packs`) and
// applied here. The fallback variables below mirror those pack seeds
// mapped onto GUI token names, so a saved pack still renders before the
// bridge answers (or against an older bridge with no payload); bridge
// values win when present because the platform seed is the source.

export const THEME_IDS = [
  'dark',
  'light',
  'high-contrast-dark',
  'high-contrast-light',
  'colorblind-dark',
  'colorblind-light',
  'monochrome-dark',
] as const;

export type ThemeId = (typeof THEME_IDS)[number];

export function isThemeId(value: unknown): value is ThemeId {
  return typeof value === 'string' && (THEME_IDS as readonly string[]).includes(value);
}

/** Which built-in theme a pack builds on (drives the `light` class). */
export function themeBase(theme: ThemeId): 'dark' | 'light' {
  return theme.endsWith('light') ? 'light' : 'dark';
}

export function isAccessibilityPack(theme: ThemeId): boolean {
  return theme !== 'dark' && theme !== 'light';
}

export interface ThemePackPayload {
  id: string;
  name?: string;
  description?: string;
  is_dark?: boolean;
  css_vars?: Record<string, string>;
}

// GUI tokens a pack may restyle. Anything outside this list in a bridge
// payload is dropped: the payload crosses a process boundary and must
// never be able to inject arbitrary CSS properties or values.
export const THEME_CSS_TOKENS = [
  '--ac-text', '--ac-text-muted', '--ac-text-dim',
  '--ac-bg-window', '--ac-bg-sidebar', '--ac-bg-canvas', '--ac-bg-surface',
  '--ac-bg-elevated', '--ac-bg-code', '--ac-bg-user-msg',
  '--ac-border', '--ac-border-subtle', '--ac-border-glow',
  '--ac-gold', '--ac-gold-bright', '--ac-gold-soft', '--ac-gold-text',
  '--ac-success', '--ac-info', '--ac-violet', '--ac-warning', '--ac-danger',
  '--ac-focus', '--ac-hover', '--ac-active', '--ac-selected-bg',
  '--ac-selected-border', '--ac-font-scale',
] as const;

const TOKEN_SET = new Set<string>(THEME_CSS_TOKENS);
// Hex, rgb()/rgba() with plain numeric channels, or a bare scale number.
// No url(), no var(), no semicolons/braces — nothing that can break out.
const SAFE_VALUE = /^(#[0-9a-fA-F]{3,8}|rgba?\(\s*[\d.]+%?\s*(,\s*[\d.]+%?\s*){2,3}\)|\d+(\.\d+)?)$/;

/** Keep only whitelisted tokens with plain colour/number values. */
export function sanitizeThemeCssVars(
  vars: Record<string, unknown> | null | undefined,
): Record<string, string> {
  const out: Record<string, string> = {};
  if (!vars || typeof vars !== 'object') return out;
  for (const [token, value] of Object.entries(vars)) {
    if (!TOKEN_SET.has(token) || typeof value !== 'string') continue;
    const trimmed = value.trim();
    if (SAFE_VALUE.test(trimmed)) out[token] = trimmed;
  }
  return out;
}

type Seed = {
  fg: string; muted: string; subtle: string; surface: string; alt: string;
  border: string; red: string; orange: string; yellow: string; green: string;
  cyan: string; blue: string; magenta: string; accent: string;
};

// Mirrors of the platform seeds (themes_accessibility.rs). Keep in sync;
// the bridge payload overrides these at runtime when it arrives.
const PACK_SEEDS: Record<string, Seed> = {
  'high-contrast-dark': {
    fg: '#ffffff', muted: '#dcdcdc', subtle: '#bebebe', surface: '#000000',
    alt: '#202020', border: '#c8c8c8', red: '#ff7878', orange: '#ffb454',
    yellow: '#ffeb78', green: '#78ff96', cyan: '#78ebff', blue: '#8cbeff',
    magenta: '#ff96ff', accent: '#ffeb78',
  },
  'high-contrast-light': {
    fg: '#000000', muted: '#282828', subtle: '#464646', surface: '#ffffff',
    alt: '#e8e8e8', border: '#282828', red: '#b40000', orange: '#aa5000',
    yellow: '#825f00', green: '#007828', cyan: '#006e82',
    blue: '#003cc8', magenta: '#a000a0', accent: '#003cc8',
  },
  'colorblind-dark': {
    fg: '#f0f0f0', muted: '#c8c8c8', subtle: '#a0a0a0', surface: '#121214',
    alt: '#242428', border: '#6e6e74', red: '#d55e00', orange: '#e69f00',
    yellow: '#f0e442', green: '#009e73', cyan: '#56b4e9', blue: '#0072b2',
    magenta: '#cc79a7', accent: '#56b4e9',
  },
  'colorblind-light': {
    fg: '#141414', muted: '#3c3c3c', subtle: '#5f5f5f', surface: '#ffffff',
    alt: '#eeeeee', border: '#8c8c8c', red: '#be5000', orange: '#b47800',
    yellow: '#8c7d00', green: '#00825f', cyan: '#1e82be', blue: '#005fa0',
    magenta: '#af5f8c', accent: '#005fa0',
  },
  'monochrome-dark': {
    fg: '#f5f5f5', muted: '#cdcdcd', subtle: '#a5a5a5', surface: '#0c0c0c',
    alt: '#222222', border: '#787878', red: '#ffffff', orange: '#e1e1e1',
    yellow: '#ebebeb', green: '#d7d7d7', cyan: '#e6e6e6', blue: '#f0f0f0',
    magenta: '#dcdcdc', accent: '#ffffff',
  },
};

/** Map a platform seed onto GUI token names (same mapping the bridge
 *  payload uses; see configuration.rs `theme_pack_payloads`). */
export function cssVarsFromSeed(seed: Seed): Record<string, string> {
  return {
    '--ac-text': seed.fg,
    '--ac-text-muted': seed.muted,
    '--ac-text-dim': seed.subtle,
    '--ac-bg-window': seed.surface,
    '--ac-bg-sidebar': seed.surface,
    '--ac-bg-canvas': seed.surface,
    '--ac-bg-surface': seed.alt,
    '--ac-bg-elevated': seed.alt,
    '--ac-bg-code': seed.surface,
    '--ac-bg-user-msg': seed.alt,
    '--ac-border': seed.border,
    '--ac-border-subtle': seed.border,
    '--ac-border-glow': seed.accent,
    '--ac-gold': seed.accent,
    '--ac-gold-bright': seed.accent,
    '--ac-gold-text': seed.surface,
    '--ac-success': seed.green,
    '--ac-info': seed.cyan,
    '--ac-violet': seed.magenta,
    '--ac-warning': seed.orange,
    '--ac-danger': seed.red,
    '--ac-focus': seed.accent,
    '--ac-selected-border': seed.accent,
  };
}

/** Fallback variables for a pack (empty for built-in dark/light). */
export function fallbackThemeCssVars(theme: ThemeId): Record<string, string> {
  const seed = PACK_SEEDS[theme];
  return seed ? cssVarsFromSeed(seed) : {};
}

/** Effective variables: fallback seed, overridden by the bridge payload
 *  for the same pack when one has arrived. */
export function resolveThemeCssVars(
  theme: ThemeId,
  packs: ThemePackPayload[] | null | undefined,
): Record<string, string> {
  const fallback = fallbackThemeCssVars(theme);
  const pack = packs?.find(entry => entry.id === theme);
  if (!pack) return fallback;
  return { ...fallback, ...sanitizeThemeCssVars(pack.css_vars) };
}

/** Apply variables as inline custom properties; clears every pack token
 *  first so switching back to dark/light leaves no residue. */
export function applyThemeCssVars(
  vars: Record<string, string>,
  root: { style: { setProperty(name: string, value: string): void; removeProperty(name: string): void } },
): void {
  for (const token of THEME_CSS_TOKENS) {
    const value = vars[token];
    if (value) root.style.setProperty(token, value);
    else root.style.removeProperty(token);
  }
}

/** Shared display.font_scale (0.8..=2.0) <-> GUI font size in px. */
export function clampFontScale(scale: unknown): number {
  const value = typeof scale === 'number' ? scale : Number(scale);
  if (!Number.isFinite(value) || value <= 0) return 1;
  return Math.min(2, Math.max(0.8, value));
}

export function fontScaleToPx(scale: unknown): number {
  return Math.round(14 * clampFontScale(scale));
}

export function fontPxToScale(px: number): number {
  return clampFontScale(px / 14);
}
