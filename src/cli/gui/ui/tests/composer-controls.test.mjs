import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// Composer model/effort controls are the most-tapped targets in the GUI;
// they must meet touch-target sizing (40px default, 44px coarse pointer),
// not the 32/28px shipped in 1.1.52.
test('composer controls meet touch-target sizes', async () => {
  const css = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
  for (const selector of ['.ac-model-trigger', '.ac-model-option', '.ac-effort-btn']) {
    const rule = css.match(new RegExp(`\\${selector} \\{([^}]*)\\}`));
    assert.ok(rule, `${selector} rule missing`);
    const minHeight = rule[1].match(/min-height:\s*(\d+)px/);
    assert.ok(minHeight, `${selector} has no min-height`);
    assert.ok(Number(minHeight[1]) >= 40, `${selector} min-height ${minHeight[1]}px < 40px`);
  }
  assert.ok(
    /@media \(pointer: coarse\) \{[^}]*\.ac-effort-btn[^}]*min-height:\s*44px/s.test(css),
    'coarse-pointer targets must be 44px',
  );
});

// Round 2 (audit #14/#15): the model picker is a combobox/listbox whose
// highlighted row is the Enter target, with a Tab trap and Esc/focus-return;
// unsupported effort levels are focusable aria-disabled with a visible hint,
// never title-only explanations on disabled buttons.
test('model picker uses combobox/listbox semantics with highlighted Enter target', async () => {
  const composer = await readFile(
    new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /aria-haspopup="listbox"/);
  assert.doesNotMatch(composer, /aria-haspopup="dialog"/);
  assert.match(composer, /role="combobox"[\s\S]*?aria-activedescendant=/);
  assert.match(composer, /role="listbox"[\s\S]*?aria-label=\{t\('modelPickerLabel'\)\}/);
  assert.match(composer, /role="option"[\s\S]*?data-highlighted=\{highlighted/);
  assert.match(composer, /aria-selected=\{current\}/);
  // Enter selects the highlighted model, not blindly the first option.
  assert.match(composer, /event\.key === 'Enter'[\s\S]*?selectModel\(highlightedModel\)/);
  assert.doesNotMatch(composer, /options\[0\]\.click\(\)/);
  // Tab trap + Esc with focus return to the trigger.
  assert.match(composer, /event\.key === 'Tab'[\s\S]*?focusable\[next\]\.focus/);
  assert.match(composer, /event\.key === 'Escape'[\s\S]*?modelToggleRef\.current\?\.focus\(\)/);
  const css = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
  assert.match(css, /\.ac-model-option\[data-highlighted="true"\]/);
});

test('unsupported effort is aria-disabled, focusable, with a visible hint', async () => {
  const composer = await readFile(
    new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /aria-disabled=\{unavailable \|\| undefined\}/);
  assert.match(composer, /aria-describedby=\{unavailable \? effortHintId : undefined\}/);
  assert.match(composer, /id=\{effortHintId\} className="ac-effort-hint/);
  assert.match(composer, /t\('effortUnsupportedHint'\)/);
  // The old title-only explanation on a disabled button is gone.
  assert.doesNotMatch(composer, /Not supported by this model/);
  assert.doesNotMatch(composer, /disabled=\{modelControlsDisabled \|\| unsupported/);
});

test('errors render through the localized ErrorNotice with copyable detail', async () => {
  const app = await readFile(new URL('../src/App.tsx', import.meta.url), 'utf8');
  const composer = await readFile(
    new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  const notice = await readFile(
    new URL('../src/components/ErrorNotice.tsx', import.meta.url), 'utf8');
  assert.match(app, /<ErrorNotice[\s\S]*?history=\{sessionErrorHistory\}/);
  assert.match(composer, /<ErrorNotice[\s\S]*?message=\{composerError\}/);
  assert.match(notice, /classifyErrorKind\(message\)/);
  assert.match(notice, /errorNetwork|SUMMARY_KEYS/);
  assert.match(notice, /<details className="ac-error-notice-details">/);
  assert.match(notice, /copyTextToClipboard\(detail\)/);
});
