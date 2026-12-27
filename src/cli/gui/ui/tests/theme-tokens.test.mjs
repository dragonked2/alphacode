import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { test } from 'node:test';

async function walk(dir) {
  const out = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = new URL(e.name + (e.isDirectory() ? '/' : ''), dir);
    if (e.isDirectory()) out.push(...(await walk(p)));
    else if (e.name.endsWith('.tsx')) out.push(p);
  }
  return out;
}

test('components use theme tokens, not fixed dark backgrounds, for base surfaces', async () => {
  const banned = /bg-\[#(0A0D14|0E121A|0F131D|10141E|111622|121622|121620|131926|141824|141926|151A28|181D29|191F2D|1D2332|1E2536|202738|212738|252C3D)\](?!\/)/i;
  const files = await walk(new URL('../src/components/', import.meta.url));
  const offenders = [];
  for (const f of files) if (banned.test(await readFile(f, 'utf8'))) offenders.push(f.pathname);
  assert.deepEqual(offenders, []);
});

// ---- Phase 2 design system (added with the visual pass) ----

async function cssText() {
  return readFile(new URL('../src/index.css', import.meta.url), 'utf8');
}

function tokenBlock(css, startMarker) {
  const start = css.indexOf(startMarker);
  assert.notEqual(start, -1, `missing block ${startMarker}`);
  const open = css.indexOf('{', start);
  const close = css.indexOf('\n}', open);
  return css.slice(open, close);
}

function hexTokens(block) {
  const map = {};
  for (const m of block.matchAll(/(--ac-[a-z0-9-]+):\s*(#[0-9A-Fa-f]{6})\b/g)) map[m[1]] = m[2];
  return map;
}

function luminance(hex) {
  const rgb = [0, 2, 4].map(i => parseInt(hex.slice(1 + i, 3 + i), 16) / 255)
    .map(c => (c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4)));
  return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
}
function contrast(a, b) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

test('design-system scale tokens are defined (type, spacing, radius, shadow, motion)', async () => {
  const css = await cssText();
  for (const name of [
    '--ac-text-display', '--ac-text-title', '--ac-text-body', '--ac-text-caption', '--ac-text-code',
    '--ac-leading-body', '--ac-measure',
    '--ac-space-1', '--ac-space-2', '--ac-space-3', '--ac-space-4', '--ac-space-5', '--ac-space-6',
    '--ac-radius-sm', '--ac-radius-md', '--ac-radius-lg', '--ac-radius-xl',
    '--ac-shadow-sm', '--ac-shadow-md', '--ac-shadow-lg', '--ac-shadow-dialog',
    '--ac-duration-fast', '--ac-duration-base', '--ac-ease',
    '--ac-info', '--ac-success-bg', '--ac-warning-bg',
    '--ac-code-keyword', '--ac-code-string', '--ac-code-number', '--ac-code-comment', '--ac-code-function',
    '--ac-diff-add-bg', '--ac-diff-del-bg', '--ac-skeleton-base',
    '--ac-hover', '--ac-active', '--ac-selected-bg', '--ac-selected-border', '--ac-focus',
  ]) assert.ok(css.includes(`${name}:`), `missing token ${name}`);
  // Shared component classes that carry the system into markup.
  for (const cls of ['.ac-dialog', '.ac-empty-state', '.ac-skeleton', '.ac-kbd', '.ac-section-label',
    '.ac-message--user', '.ac-message--assistant', '.ac-status-pill--danger', '.ac-code-scroll', '.ac-conv-row']) {
    assert.ok(css.includes(cls), `missing class ${cls}`);
  }
  // Tailwind 4 theme bridge exposes the tokens as utilities.
  assert.ok(css.includes('@theme inline'), 'missing @theme bridge');
  assert.ok(css.includes('--text-ac-caption:'), 'missing Tailwind text token');
});

test('foreground/background token pairs meet WCAG AA contrast in both themes', async () => {
  const css = await cssText();
  const themes = [
    ['dark', hexTokens(tokenBlock(css, ':root {'))],
    ['light', hexTokens(tokenBlock(css, 'html.light,'))],
  ];
  const pairs = [
    ['--ac-text', '--ac-bg-canvas'], ['--ac-text-muted', '--ac-bg-canvas'],
    ['--ac-text-dim', '--ac-bg-canvas'], ['--ac-gold', '--ac-bg-canvas'],
    ['--ac-info', '--ac-bg-canvas'],
    ['--ac-danger', '--ac-bg-canvas'], ['--ac-success', '--ac-bg-canvas'],
    ['--ac-code-keyword', '--ac-bg-code'], ['--ac-code-string', '--ac-bg-code'],
    ['--ac-code-number', '--ac-bg-code'], ['--ac-code-function', '--ac-bg-code'],
  ];
  for (const [theme, tokens] of themes) {
    for (const [fg, bg] of pairs) {
      assert.ok(tokens[fg] && tokens[bg], `${theme}: missing ${fg} or ${bg}`);
      const ratio = contrast(tokens[fg], tokens[bg]);
      assert.ok(ratio >= 4.5, `${theme}: ${fg} on ${bg} is ${ratio.toFixed(2)}:1 (< 4.5)`);
    }
  }
});

test('focus indicator tokens meet WCAG non-text contrast (3:1) in both themes', async () => {
  const css = await cssText();
  const themes = [
    ['dark', hexTokens(tokenBlock(css, ':root {'))],
    ['light', hexTokens(tokenBlock(css, 'html.light,'))],
  ];
  // --ac-focus is the keyboard ring on every base surface a focusable element can sit on.
  for (const [theme, tokens] of themes) {
    for (const fg of ['--ac-focus']) {
      for (const bg of ['--ac-bg-window', '--ac-bg-canvas', '--ac-bg-elevated']) {
        assert.ok(tokens[fg] && tokens[bg], `${theme}: missing ${fg} or ${bg}`);
        const ratio = contrast(tokens[fg], tokens[bg]);
        assert.ok(ratio >= 3, `${theme}: focus ${fg} on ${bg} is ${ratio.toFixed(2)}:1 (< 3)`);
      }
    }
  }
  // The global keyboard focus ring must be token-driven, not a fixed colour.
  assert.match(css, /:focus-visible\s*{[^}]*var\(--ac-/, 'global :focus-visible rule is not token-driven');
});

test('shared shell classes the components rely on are defined', async () => {
  const css = await cssText();
  for (const cls of ['.ac-menu-panel', '.ac-dialog-pad', '.ac-dialog-header',
    '.ac-empty-state--compact', '.ac-skeleton--shimmer']) {
    assert.ok(css.includes(cls), `missing class ${cls}`);
  }
});

// ---- Full-polish pass: severity scale, terminal chrome, no-hex guard ----

test('severity scale tokens are defined in both themes and meet AA on canvas', async () => {
  const css = await cssText();
  const themes = [
    ['dark', hexTokens(tokenBlock(css, ':root {'))],
    ['light', hexTokens(tokenBlock(css, 'html.light,'))],
  ];
  for (const [theme, tokens] of themes) {
    for (const name of ['--ac-sev-critical', '--ac-sev-high', '--ac-sev-medium']) {
      assert.ok(tokens[name], `${theme}: missing ${name}`);
      const ratio = contrast(tokens[name], tokens['--ac-bg-canvas']);
      assert.ok(ratio >= 4.5, `${theme}: ${name} on canvas is ${ratio.toFixed(2)}:1 (< 4.5)`);
    }
  }
  for (const name of ['--ac-sev-critical-bg', '--ac-sev-critical-border', '--ac-sev-critical-solid',
    '--ac-sev-high-bg', '--ac-sev-high-border', '--ac-sev-high-solid',
    '--ac-sev-medium-bg', '--ac-sev-medium-border', '--ac-sev-medium-solid', '--ac-info-border']) {
    assert.ok(css.includes(`${name}:`), `missing token ${name}`);
  }
});

test('terminal chrome tokens are defined (dark in both themes by design)', async () => {
  const css = await cssText();
  const dark = hexTokens(tokenBlock(css, ':root {'));
  for (const name of ['--ac-term-bg', '--ac-term-bar', '--ac-term-dot-close', '--ac-term-dot-min', '--ac-term-dot-max']) {
    assert.ok(dark[name], `missing terminal token ${name}`);
  }
});

test('tool card and recon dashboard carry no hard-coded hex colours', async () => {
  for (const rel of ['tools/ToolCard.tsx', 'workbench/ReconDashboard.tsx']) {
    const src = await readFile(new URL(`../src/components/${rel}`, import.meta.url), 'utf8');
    assert.ok(!/#[0-9A-Fa-f]{6}\b/.test(src), `${rel} still contains a hard-coded hex colour`);
  }
});

test('components do not bypass tokens with brand hex or decorative gradients', async () => {
  const files = await walk(new URL('../src/components/', import.meta.url));
  const offenders = [];
  for (const f of files) {
    const src = await readFile(f, 'utf8');
    if (/#F1C86A|#FFD34D|linear-gradient|bg-gradient-to/.test(src)) offenders.push(f.pathname);
  }
  assert.deepEqual(offenders, []);
});

// Round 2: the picker panel, effort hint, and error detail sit on elevated /
// surface / code backgrounds — those pairs must meet AA too, not just canvas.
test('round-2 surfaces meet WCAG AA contrast in both themes', async () => {
  const css = await cssText();
  const themes = [
    ['dark', hexTokens(tokenBlock(css, ':root {'))],
    ['light', hexTokens(tokenBlock(css, 'html.light,'))],
  ];
  const pairs = [
    ['--ac-text', '--ac-bg-elevated'], ['--ac-text-muted', '--ac-bg-elevated'],
    ['--ac-text', '--ac-bg-surface'], ['--ac-text-muted', '--ac-bg-surface'],
    ['--ac-text', '--ac-bg-code'], ['--ac-code-comment', '--ac-bg-code'],
  ];
  for (const [theme, tokens] of themes) {
    for (const [fg, bg] of pairs) {
      assert.ok(tokens[fg] && tokens[bg], `${theme}: missing ${fg} or ${bg}`);
      const ratio = contrast(tokens[fg], tokens[bg]);
      assert.ok(ratio >= 4.5, `${theme}: ${fg} on ${bg} is ${ratio.toFixed(2)}:1 (< 4.5)`);
    }
  }
  // Round-2 classes exist and are token-driven (no hard-coded colours).
  for (const cls of ['.ac-error-notice', '.ac-effort-hint', '.ac-empty-next', '.ac-spinner',
    '.ac-model-option[data-highlighted="true"]', '.ac-effort-btn[aria-disabled="true"]']) {
    assert.ok(css.includes(cls), `missing class ${cls}`);
  }
});
