import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/conversationSearch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { ConversationSearch } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('streaming preserves match identity until membership changes', () => {
  const search = new ConversationSearch();
  const history = { id: 'history', content: 'MATCH in history' };
  const first = search.find([history, { id: 'live', content: 'ma' }], ' match ');
  assert.deepEqual(first, ['history']);
  assert.equal(search.find([history, { id: 'live', content: 'mat' }], 'match'), first);
  assert.deepEqual(search.find([history, { id: 'live', content: 'match' }], 'match'), ['history', 'live']);
  // Same-length corrections must invalidate cached lowercase text.
  assert.deepEqual(search.find([{ id: 'history', content: 'other in history' }], 'match'), []);
});

test('search handles reordering, deletion, Unicode, and clearing', () => {
  const search = new ConversationSearch();
  const messages = [{ id: 'a', content: '確認 مرحبا ALPHA' }, { id: 'b', content: 'alpha' }];
  assert.deepEqual(search.find(messages, 'ALPHA'), ['a', 'b']);
  assert.deepEqual(search.find([...messages].reverse(), 'alpha'), ['b', 'a']);
  assert.deepEqual(search.find(messages, 'مرحبا'), ['a']);
  assert.deepEqual(search.find(messages, '確認'), ['a']);
  assert.deepEqual(search.find([], 'alpha'), []);
  assert.equal(search.cache.size, 0);
  search.find(messages, 'alpha');
  assert.deepEqual(search.find(messages, '  '), []);
  assert.equal(search.cache.size, 0);
});

test('unchanged history is normalized once across streamed updates and queries', () => {
  const search = new ConversationSearch();
  const history = { id: 'old', content: 'large completed reply' };
  search.find([history], 'reply');
  const cached = search.cache.get('old');
  for (let i = 0; i < 100; i++) {
    search.find([history, { id: 'live', content: `reply ${i}` }], i % 2 ? 'reply' : 'large');
    assert.equal(search.cache.get('old'), cached);
  }
});
