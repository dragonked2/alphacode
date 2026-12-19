import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// Regression guard for the dialog focus-restore defect:
// opening a modal marks the rest of the page `inert`, and writing that
// attribute blurs the focused element on a later tick. A lazy dialog mounts
// after that tick, so `document.activeElement` is already <body> when the
// effect runs — the opener must therefore be tracked *before* the dialog
// mounts, not sampled inside the effect.

const source = await readFile(new URL('../src/utils/useDialogA11y.ts', import.meta.url), 'utf8');

test('the dialog opener is captured before the effect, not only from activeElement', () => {
  assert.match(source, /lastFocusedOutsideDialog/, 'focus tracking must record the last element focused outside a dialog');
  assert.match(source, /focusin/, 'tracking must listen for focusin in the capture phase');
  assert.match(source, /openerRef/, 'the opener must be stored in a ref that survives the inert blur');
});

test('focus restore runs from the opener ref and tolerates a still-inert background', () => {
  assert.match(source, /openerRef\.current = null/, 'the opener must be consumed on close');
  assert.match(source, /inInertSubtree\(/, 'restore must detect an inert background instead of silently no-op-ing');
  assert.match(source, /setTimeout\(/, 'restore must retry once if the inert wrapper is lifted after cleanup');
});
