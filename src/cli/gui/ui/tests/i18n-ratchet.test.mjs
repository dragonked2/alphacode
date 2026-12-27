import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { test } from 'node:test';

// i18n ratchet (audit #11): strings belong in the en/ar catalog, where key
// parity is checkable, not in inline `isAr ? … : …` ternaries scattered
// through JSX — the shape that let an encoding-corrupted save destroy the
// Arabic labels in 1.1.52 with nothing to catch it. The ternary count may
// only go down; when you migrate strings to the catalog, lower the ceiling.
// 1213 -> 56: the remaining ternaries are locale/dir switches, data-pair
// selectors (labelAr/labelEn fields), and plural logic, not label strings.
const IS_AR_TERNARY_CEILING = 56;

function catalogKeys(source) {
  return [...source.matchAll(/^ {2}(\w+):/gm)].map(m => m[1]);
}

async function walk(dir) {
  const out = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = new URL(e.name + (e.isDirectory() ? '/' : ''), dir);
    if (e.isDirectory()) out.push(...(await walk(p)));
    else if (/\.(ts|tsx)$/.test(e.name)) out.push(p);
  }
  return out;
}

test('en/ar catalogs have identical key sets', async () => {
  const en = catalogKeys(await readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8'));
  const ar = catalogKeys(await readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8'));
  assert.equal(new Set(en).size, en.length, 'duplicate keys in en.ts');
  assert.equal(new Set(ar).size, ar.length, 'duplicate keys in ar.ts');
  assert.deepEqual([...ar].sort(), [...en].sort(), 'en/ar key parity broken');
});

test('round-2 catalog keys exist in both languages with real Arabic', async () => {
  const en = await readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8');
  const ar = await readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8');
  for (const key of [
    'modelPickerLabel', 'modelPickerHint', 'modelNoMatch', 'modelClearSearch',
    'effortLabel', 'effortUnsupportedHint', 'effortNoneHint', 'composerHints',
    'emptyNextStep', 'errorNetwork', 'errorAuth', 'errorRateLimit',
    'errorContext', 'errorDetails', 'errorCopyDetails', 'errorDismiss',
  ]) {
    assert.ok(en.includes(`${key}:`), `en.ts missing ${key}`);
    const arLine = ar.split('\n').find(line => line.trimStart().startsWith(`${key}:`));
    assert.ok(arLine, `ar.ts missing ${key}`);
    assert.match(arLine, /[\u0600-\u06FF]/, `ar.ts ${key} has no Arabic text: ${arLine}`);
  }
});

test('inline isAr ternaries do not grow (ratchet)', async () => {
  const files = (await walk(new URL('../src/', import.meta.url)))
    .filter(f => !f.pathname.includes('/src/i18n/'));
  let count = 0;
  for (const f of files) {
    count += ((await readFile(f, 'utf8')).match(/isAr \?/g) ?? []).length;
  }
  assert.ok(
    count <= IS_AR_TERNARY_CEILING,
    `isAr ternaries grew to ${count} (ceiling ${IS_AR_TERNARY_CEILING}); ` +
    'put new strings in src/i18n/en.ts + ar.ts and use t() instead',
  );
});
