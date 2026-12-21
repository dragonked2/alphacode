import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/conversationSearch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { ConversationSearch, firstCodeHit, historyRange, promptsForPage, searchMatchIndex } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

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

test('long histories open at the tail and distant hits use a bounded page', () => {
  assert.deepEqual(historyRange(0), { start: 0, end: null });
  assert.deepEqual(historyRange(75), { start: 0, end: null });
  assert.deepEqual(historyRange(10000), { start: 9900, end: null });
  assert.deepEqual(historyRange(10000, 7), { start: 0, end: 100 });
  assert.deepEqual(historyRange(10000, 5000), { start: 4950, end: 5050 });
  assert.deepEqual(historyRange(10000, 9999), { start: 9900, end: null });
});

test('retry uses the prompt from before the page including images', () => {
  const prompt = { role: 'user', content: '', images: ['image'] };
  const reply = { role: 'assistant', content: 'partial' };
  const next = { role: 'user', content: 'continue' };
  const history = [prompt, reply, reply, next, reply];
  assert.deepEqual(promptsForPage(history, 2, 5), [prompt, prompt, next]);
  assert.deepEqual(promptsForPage(history, 0, 1), [undefined]);
});

test('large results remain searchable without retaining a second full copy', () => {
  const search = new ConversationSearch();
  const messages = [{ id: 'file', content: 'A'.repeat(4 * 1024 * 1024) + 'tail' }];
  assert.deepEqual(search.find(messages, 'TAIL'), ['file']);
  assert.equal(search.cache.get('file').lower, undefined);
  assert.deepEqual(search.find(messages, 'missing'), []);
});

test('recent messages receive cache space before old large replies', () => {
  const search = new ConversationSearch();
  const old = { id: 'old', content: 'A'.repeat(4 * 1024 * 1024 - 4) + 'hit' };
  const live = { id: 'live', content: 'HIT in the live reply' };
  assert.deepEqual(search.find([old, live], 'hit'), ['old', 'live']);
  assert.equal(search.cache.get('old').lower, undefined);
  assert.equal(search.cache.get('live').lower, live.content.toLowerCase());
});


test('search selection never carries a stale result index into a new query', () => {
  assert.equal(searchMatchIndex({ query: 'alpha', index: 4 }, 'alpha', ['a', 'b', 'c', 'd', 'e']), 4);
  assert.equal(searchMatchIndex({ query: 'alpha', index: 4 }, 'beta', ['a', 'b', 'c', 'd', 'e']), 0);
  assert.equal(searchMatchIndex({ query: 'alpha', index: 4 }, 'alpha', ['a', 'b']), 1);
  assert.equal(searchMatchIndex({ query: 'alpha', index: 0 }, 'alpha', []), 0);
  assert.equal(searchMatchIndex({ query: 'alpha', index: -1 }, 'alpha', ['a']), 0);
});

test('search selection follows the same message when live results are inserted or reordered', () => {
  const selection = { query: 'alpha', index: 2, messageId: 'current' };
  assert.equal(searchMatchIndex(selection, 'alpha', ['new', 'first', 'second', 'current', 'last']), 3);
  assert.equal(searchMatchIndex(selection, 'alpha', ['first', 'new', 'current']), 2);
  // If the selected match disappears, keep the previous position when possible.
  assert.equal(searchMatchIndex(selection, 'alpha', ['first', 'last']), 1);
});

test('a distant page retries delivered prompts only, including image-only prompts', () => {
  const image = { role: 'user', content: '', images: ['photo'] };
  const answer = { role: 'assistant', content: 'reply' };
  const sent = { role: 'user', content: 'continue' };
  const history = [...Array(400).fill(answer), image,
    { ...sent, delivery: 'discarded' }, answer, { ...sent, delivery: 'queued' }, answer, sent, answer];
  const prompts = promptsForPage(history, 402, history.length);
  assert.deepEqual(prompts, [image, image, image, image, sent]);
});

test('code search preserves source offsets, treats punctuation literally and ignores blank queries', () => {
  const source = 'İ界 library.list() + library.list()';
  const hit = firstCodeHit(source, ' LIBRARY.list() ');
  assert.deepEqual(hit, { start: 3, end: 17 });
  assert.equal(source.slice(hit.start, hit.end), 'library.list()');
  assert.deepEqual(firstCodeHit('İx', 'i̇'), { start: 0, end: 1 });
  assert.deepEqual(firstCodeHit('İ', 'i̇'), { start: 0, end: 1 });
  assert.equal(firstCodeHit(source, 'library.*'), null);
  assert.equal(firstCodeHit(source, ' '), null);
  assert.equal(firstCodeHit(source), null);
  assert.deepEqual(firstCodeHit('a[b]', '[b]'), { start: 1, end: 4 });
});
