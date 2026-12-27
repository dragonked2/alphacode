import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

// Integration seams: platform theme packs -> GUI CSS variables, shared
// font scale, model capability badges, and slash-command truth
// (curated + dynamic custom commands) across menu/palette/typed input.

async function loadUtil(name) {
  const source = await readFile(new URL(`../src/utils/${name}.ts`, import.meta.url), 'utf8');
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  // modelChoices imports types only; strip any residual import lines.
  const stripped = outputText.replace(/^import[^;]+;$/gm, '');
  return import(`data:text/javascript;base64,${Buffer.from(stripped).toString('base64')}`);
}

const themePacks = await loadUtil('themePacks');
const slashTruth = await loadUtil('slashTruth');
const modelChoices = await loadUtil('modelChoices');

test('theme ids include high-contrast and colorblind packs, bases resolve', () => {
  for (const id of ['high-contrast-dark', 'high-contrast-light', 'colorblind-dark', 'colorblind-light', 'monochrome-dark']) {
    assert.ok(themePacks.isThemeId(id), id);
    assert.ok(themePacks.isAccessibilityPack(id), id);
  }
  assert.equal(themePacks.isThemeId('solarized'), false);
  assert.equal(themePacks.isThemeId(undefined), false);
  assert.equal(themePacks.themeBase('high-contrast-light'), 'light');
  assert.equal(themePacks.themeBase('colorblind-dark'), 'dark');
  assert.equal(themePacks.themeBase('light'), 'light');
});

test('fallback pack vars use GUI tokens with platform seed values', () => {
  const vars = themePacks.fallbackThemeCssVars('high-contrast-dark');
  assert.equal(vars['--ac-text'], '#ffffff');
  assert.equal(vars['--ac-bg-canvas'], '#000000');
  assert.ok(!('--ac-fg' in vars), 'platform token names must not leak');
  assert.ok(!('--ac-surface' in vars));
  assert.deepEqual(themePacks.fallbackThemeCssVars('dark'), {});
  const cb = themePacks.fallbackThemeCssVars('colorblind-dark');
  assert.equal(cb['--ac-danger'], '#d55e00'); // vermillion, not red/green pair
  assert.equal(cb['--ac-success'], '#009e73'); // bluish green
});

test('bridge pack payload overrides fallback, hostile vars are dropped', () => {
  const packs = [{
    id: 'high-contrast-dark',
    css_vars: {
      '--ac-text': '#fefefe',
      '--ac-bg-canvas': 'url(javascript:alert(1))',
      '--evil': '#fff',
      '--ac-border': '#fff; } body { display:none',
      '--ac-font-scale': '1.300',
    },
  }];
  const vars = themePacks.resolveThemeCssVars('high-contrast-dark', packs);
  assert.equal(vars['--ac-text'], '#fefefe', 'bridge value wins');
  assert.equal(vars['--ac-bg-canvas'], '#000000', 'hostile value dropped, fallback kept');
  assert.ok(!('--evil' in vars));
  assert.equal(vars['--ac-border'], '#c8c8c8');
  assert.equal(vars['--ac-font-scale'], '1.300');
});

test('applying vars clears pack tokens when returning to built-in theme', () => {
  const store = new Map();
  const root = {
    style: {
      setProperty: (k, v) => store.set(k, v),
      removeProperty: k => store.delete(k),
    },
  };
  themePacks.applyThemeCssVars(themePacks.fallbackThemeCssVars('monochrome-dark'), root);
  assert.equal(store.get('--ac-text'), '#f5f5f5');
  themePacks.applyThemeCssVars({}, root);
  assert.equal(store.size, 0, 'no pack residue on dark/light');
});

test('font scale clamps and round-trips through px', () => {
  assert.equal(themePacks.clampFontScale(99), 2);
  assert.equal(themePacks.clampFontScale(0.1), 0.8);
  assert.equal(themePacks.clampFontScale(Number.NaN), 1);
  assert.equal(themePacks.fontScaleToPx(1), 14);
  assert.equal(themePacks.fontScaleToPx(1.5), 21);
  assert.equal(themePacks.fontPxToScale(14), 1);
});

test('slash truth: six commands implemented, custom dynamic, maintainer never', () => {
  for (const cmd of ['/mode', '/agent', '/goal', '/todos', '/diff', '/undo']) {
    assert.ok(slashTruth.isGuiSlashCommand(cmd), cmd);
  }
  const backend = [
    { name: '/mode', help: 'mode', kind: 'session' },
    { name: '/my-review', help: 'Review it', kind: 'prompt_template' },
    { name: '/commit-push', help: 'release', kind: 'session' },
  ];
  assert.ok(slashTruth.isGuiSlashCommand('/my-review', backend), 'custom typed command routes to backend');
  assert.equal(slashTruth.isGuiSlashCommand('/my-review'), false, 'unknown without backend list');
  assert.equal(slashTruth.isGuiSlashCommand('/commit-push', backend), false);
  assert.equal(slashTruth.isGuiSlashCommand('/nope', backend), false);
  const dynamic = slashTruth.dynamicSlashEntries(backend, ['/mode', '/plan']);
  assert.deepEqual(dynamic.map(d => d.command), ['/my-review']);
});

test('model choices carry sanitized capability badges', () => {
  const choices = modelChoices.buildModelChoices({
    model: 'vision-1', provider: 'acme', effort: 'auto', models: ['vision-1'],
    modelOptions: [{
      id: 'vision-1', provider: 'acme',
      badges: ['Vision', 'tools', '200k ctx', 'vision', '<script>', 'x'.repeat(40)],
    }],
  });
  assert.deepEqual(choices[0].badges, ['vision', 'tools', '200k ctx']);
  const bare = modelChoices.buildModelChoices({
    model: 'm', provider: 'p', effort: 'auto', models: ['m'],
  });
  assert.deepEqual(bare[0].badges, [], 'unknown model shows no invented badges');
});

test('settings offers every theme pack with en/ar labels', async () => {
  const [settings, en, ar] = await Promise.all([
    readFile(new URL('../src/components/modals/SettingsModal.tsx', import.meta.url), 'utf8'),
    readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8'),
    readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8'),
  ]);
  assert.ok(settings.includes('THEME_IDS.map'), 'appearance cards iterate all themes');
  for (const key of ['themeHighContrastDark', 'themeHighContrastLight', 'themeColorblindDark', 'themeColorblindLight', 'themeMonochromeDark', 'vimMode']) {
    assert.ok(en.includes(`${key}:`), `en ${key}`);
    const arLine = ar.split('\n').find(line => line.trimStart().startsWith(`${key}:`));
    assert.ok(arLine && /[\u0600-\u06FF]/.test(arLine), `ar ${key} has Arabic`);
  }
});

test('bridge payload types carry badges, theme packs, font scale, vim', async () => {
  const bridge = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
  for (const needle of ['badges?: string[]', 'theme_packs?: ThemePackPayload[]', 'font_scale?: number', 'vim_mode?: boolean', 'theme?: ThemeId']) {
    assert.ok(bridge.includes(needle), needle);
  }
  const rust = await readFile(new URL('../../configuration.rs', import.meta.url), 'utf8');
  assert.ok(rust.includes('"theme_packs": theme_pack_payloads'), 'config_get ships packs');
  assert.ok(rust.includes('"display.font_scale"'), 'config_set accepts font_scale');
  assert.ok(rust.includes('"display.vim_mode"'), 'config_set accepts vim_mode');
  const runtime = await readFile(new URL('../../runtime_context.rs', import.meta.url), 'utf8');
  assert.ok(runtime.includes('enrich_model_options_badges'), 'picker options enriched with badges');
});
