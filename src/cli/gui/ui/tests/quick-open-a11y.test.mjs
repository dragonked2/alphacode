import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const source = (await readFile(new URL('../src/components/modals/QuickOpenModal.tsx', import.meta.url), 'utf8'))
  + (await readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8'))
  + (await readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8'));

test('quick-open listbox contains only file options and announces empty states separately', () => {
  const listboxStart = source.indexOf('role="listbox"');
  const listboxEnd = source.indexOf('\n        </div>', listboxStart);
  assert.notEqual(listboxStart, -1);
  assert.notEqual(listboxEnd, -1);
  const listbox = source.slice(listboxStart, listboxEnd);
  assert.match(listbox, /role="option"/);
  assert.match(listbox, /title=\{clean\}/);
  assert.doesNotMatch(listbox, /role="status"|role="alert"/);

  const emptyState = source.slice(listboxEnd);
  assert.match(emptyState, /filtered\.length === 0[\s\S]{0,250}role=\{visibleLoadState === 'error' \? 'alert' : 'status'\}/);
  assert.match(emptyState, /No matching files found/);
});

test('quick-open reports full workspace search while indexed matches remain visible', () => {
  assert.match(source, /filtered\.length > 0 && remoteSearchPending[\s\S]{0,300}role="status"/);
  assert.match(source, /Searching the full workspace…/);
  assert.match(source, /visibleLoadState === 'ready' && searchLimited && !remoteSearchPending/);
});
