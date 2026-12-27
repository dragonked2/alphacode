import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { test } from 'node:test';

// Regression guard for the 1.1.52 composer garbling: an encoding-corrupted
// save replaced Arabic/ellipsis/arrow characters with literal '?' runs
// ('??? ????', '?/? move ? ...') and shipped. No UI source may contain
// runs of question marks, the garbled '?/?' hint pattern, or U+FFFD.
async function walk(dir) {
  const out = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = new URL(e.name + (e.isDirectory() ? '/' : ''), dir);
    if (e.isDirectory()) out.push(...(await walk(p)));
    else if (/\.(ts|tsx|css)$/.test(e.name)) out.push(p);
  }
  return out;
}

test('no garbled strings in GUI source', async () => {
  const files = await walk(new URL('../src/', import.meta.url));
  const offenders = [];
  for (const file of files) {
    const text = await readFile(file, 'utf8');
    text.split('\n').forEach((line, i) => {
      if (/\?{3,}/.test(line) || line.includes('?/?') || line.includes('\uFFFD')) {
        offenders.push(`${file.pathname.split('/src/')[1]}:${i + 1}: ${line.trim()}`);
      }
    });
  }
  assert.deepEqual(offenders, [], `garbled strings found:\n${offenders.join('\n')}`);
});

test('composer Arabic labels are present, not placeholders', async () => {
  const composer = await readFile(
    new URL('../src/components/composer/Composer.tsx', import.meta.url),
    'utf8',
  );
  // Picker/effort labels moved to the i18n catalog in round 2, and the
  // remaining composer labels followed in the tx catalog migration. Either
  // way the Arabic must be present in the catalog the composer renders from.
  const ar = await readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8');
  const en = await readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8');
  for (const label of ['فتح مجلد', 'الأدوات']) {
    assert.ok(ar.includes(label), `missing restored label: ${label}`);
  }
  for (const label of ['اختيار النموذج', 'جهد الاستدلال']) {
    assert.ok(ar.includes(label), `missing catalog label: ${label}`);
  }
  assert.ok(en.includes('↑/↓ move'), 'missing English picker hint in catalog');
});
