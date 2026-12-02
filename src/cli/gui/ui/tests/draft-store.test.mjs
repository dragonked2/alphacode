import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/draftStore.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const store = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const { DRAFT_STORAGE_KEY, MAX_DRAFTS, loadDrafts, parseDrafts, saveDrafts, setDraft } = store;

function fakeStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    getItem: k => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: k => map.delete(k),
  };
}

test('a draft survives a save/load round trip (unmount or reload)', () => {
  const storage = fakeStorage();
  saveDrafts(storage, setDraft({}, '["/ws","chat-1"]', 'half-written message'));
  assert.deepEqual(loadDrafts(storage), { '["/ws","chat-1"]': 'half-written message' });
});

test('drafts are kept per conversation key', () => {
  let drafts = {};
  drafts = setDraft(drafts, 'chat-a', 'for a');
  drafts = setDraft(drafts, 'chat-b', 'for b');
  assert.equal(drafts['chat-a'], 'for a');
  assert.equal(drafts['chat-b'], 'for b');
});

test('clearing a draft removes only that key, and empty storage is cleaned up', () => {
  const storage = fakeStorage();
  let drafts = setDraft({}, 'chat-a', 'text');
  drafts = setDraft(drafts, 'chat-a', '');
  assert.deepEqual(drafts, {});
  saveDrafts(storage, drafts);
  assert.equal(storage.map.has(DRAFT_STORAGE_KEY), false);
});

test('corrupt or non-object payloads load as no drafts', () => {
  assert.deepEqual(parseDrafts('{not json'), {});
  assert.deepEqual(parseDrafts('["array"]'), {});
  assert.deepEqual(parseDrafts('{"a": 42, "b": "kept"}'), { b: 'kept' });
  assert.deepEqual(parseDrafts(null), {});
});

test('the draft map is capped, dropping the oldest conversations first', () => {
  let drafts = {};
  for (let i = 0; i < MAX_DRAFTS + 5; i++) drafts = setDraft(drafts, `chat-${i}`, `d${i}`);
  assert.equal(Object.keys(drafts).length, MAX_DRAFTS);
  assert.equal(drafts['chat-0'], undefined);
  assert.equal(drafts[`chat-${MAX_DRAFTS + 4}`], `d${MAX_DRAFTS + 4}`);
});

test('a storage backend that throws never breaks typing', () => {
  const hostile = {
    getItem() { throw new Error('denied'); },
    setItem() { throw new Error('denied'); },
    removeItem() { throw new Error('denied'); },
  };
  assert.deepEqual(loadDrafts(hostile), {});
  saveDrafts(hostile, { a: 'x' }); // must not throw
  saveDrafts(hostile, {}); // must not throw
  assert.deepEqual(loadDrafts(null), {});
});
