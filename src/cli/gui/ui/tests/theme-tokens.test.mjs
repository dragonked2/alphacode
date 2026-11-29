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
  const banned = /bg-\[#(0A0D14|0E121A|0F131D|111622|121622|121620|141926|181D29|191F2D|202738|212738|252C3D)\](?!\/)/i;
  const files = await walk(new URL('../src/components/', import.meta.url));
  const offenders = [];
  for (const f of files) if (banned.test(await readFile(f, 'utf8'))) offenders.push(f.pathname);
  assert.deepEqual(offenders, []);
});
