import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// Regression guard for the user-message alignment defect: in a column flex
// container, an auto-margin item stops being stretched, so a row with
// `margin-inline: auto` + `max-inline-size` shrinks to its content and is
// centered — which made a short prompt look centered instead of right-aligned.
// The contract is: the transcript pads itself into the same reading band as the
// composer, and every row fills that band so its own `justify-end` lands on the
// band edge.

async function css() {
  return readFile(new URL('../src/index.css', import.meta.url), 'utf8');
}

function rule(cssText, selector) {
  // Exact selector line followed by a `{ ... }` block.
  const needle = `\n${selector} {`;
  const start = cssText.indexOf(needle);
  assert.notEqual(start, -1, `missing rule for ${selector}`);
  const open = cssText.indexOf('{', start);
  const close = cssText.indexOf('\n}', open);
  return cssText.slice(open, close);
}

test('transcript rows fill the reading band instead of being auto-margin centered', async () => {
  const cssText = await css();
  const slot = rule(cssText, '.ac-transcript-content > .ac-message-slot');
  assert.match(slot, /inline-size:\s*100%/, 'row must fill the band width');
  assert.doesNotMatch(slot, /margin-inline:\s*auto/, 'row must not be centered by auto margins');
  assert.doesNotMatch(slot, /max-inline-size:\s*54rem/, 'row must not carry its own fixed cap');
});

test('transcript and composer share one reading band', async () => {
  const cssText = await css();
  const content = rule(cssText, '.ac-transcript-content');
  const composer = rule(cssText, '.ac-composer');
  const band = /padding-inline:\s*max\(1rem,\s*calc\(\(100% - var\(--ac-measure\)\) \/ 2\)\)/;
  assert.match(content, band, 'transcript band must use --ac-measure');
  assert.match(composer, band, 'composer band must use the same --ac-measure expression');
});
