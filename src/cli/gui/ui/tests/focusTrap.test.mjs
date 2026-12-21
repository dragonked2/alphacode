import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/focusTrap.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { isRadioTabStop, nextFocusIndex } = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);

test('Tab wraps from the last element to the first', () => {
  assert.equal(nextFocusIndex(2, 3, false), 0);
  assert.equal(nextFocusIndex(0, 3, false), 1);
});

test('Shift+Tab wraps from the first element to the last', () => {
  assert.equal(nextFocusIndex(0, 3, true), 2);
  assert.equal(nextFocusIndex(2, 3, true), 1);
});

test('focus outside the dialog is pulled in', () => {
  assert.equal(nextFocusIndex(-1, 3, false), 0);
  assert.equal(nextFocusIndex(-1, 3, true), 2);
});

test('an empty dialog has nothing to focus', () => {
  assert.equal(nextFocusIndex(0, 0, false), -1);
});

test('a named radio group contributes only its checked Tab stop', () => {
  const form = {};
  const radios = [
    { type: 'radio', name: 'choice', form, checked: false },
    { type: 'radio', name: 'choice', form, checked: true },
    { type: 'radio', name: 'choice', form, checked: false },
  ];
  assert.deepEqual(radios.map(radio => isRadioTabStop(radio, radios)), [false, true, false]);
});

test('radio groups without a checked option use their first enabled member', () => {
  const form = {};
  const radios = [
    { type: 'radio', name: 'choice', form, checked: false },
    { type: 'radio', name: 'choice', form, checked: false },
  ];
  assert.deepEqual(radios.map(radio => isRadioTabStop(radio, radios)), [true, false]);
});

test('radio groups keep independent form and unnamed radio Tab stops', () => {
  const formA = {};
  const formB = {};
  const radios = [
    { type: 'radio', name: 'choice', form: formA, checked: false },
    { type: 'radio', name: 'choice', form: formB, checked: false },
    { type: 'radio', name: '', form: formA, checked: false },
    { type: 'radio', name: '', form: formA, checked: false },
  ];
  assert.deepEqual(radios.map(radio => isRadioTabStop(radio, radios)), [true, true, true, true]);
});

test('dialog focus list applies native radio grouping before cycling focus', async () => {
  const dialog = await readFile(new URL('../src/utils/useDialogA11y.ts', import.meta.url), 'utf8');
  assert.match(dialog, /const radios = candidates\.filter/);
  assert.match(dialog, /isRadioTabStop\(el, radios\)/);
});

test('stylesheet keeps keyboard focus and reduced-motion rules', async () => {
  const css = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
  assert.match(css, /:focus-visible/);
  const reducedMotion = css.match(/@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n\}/);
  assert.ok(reducedMotion);
  assert.match(reducedMotion[1], /\.spin\s*\{\s*animation:\s*none !important;/);
});
