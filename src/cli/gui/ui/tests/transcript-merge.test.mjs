import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/transcriptMerge.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const { mergeTranscriptMessages } = mod;

const msg = (id, role, content, extra = {}) => ({ id, role, content, ...extra });
const payload = (messageCount, messages) => ({ messageCount, messages });

test('an empty payload carries no information and changes nothing', () => {
  const existing = [msg('a', 'user', 'hi'), msg('b', 'assistant', 'hello')];
  assert.equal(mergeTranscriptMessages(existing, payload(0, [])), existing);
});

test('a cold chat takes the payload as-is', () => {
  const window = [msg('s-msg-0', 'user', 'hi'), msg('s-msg-1', 'assistant', 'hello')];
  assert.deepEqual(mergeTranscriptMessages([], payload(2, window)), window);
});

test('returning to a live chat keeps the full local record over the truncated window', () => {
  // Local state accumulated from the stream: five prompts, full text.
  const local = [];
  for (let i = 0; i < 5; i++) {
    local.push(msg(`uuid-u${i}`, 'user', `prompt ${i} ` + 'x'.repeat(5000)));
    local.push(msg(`uuid-a${i}`, 'assistant', `answer ${i}`));
  }
  // The server window echoes the same history, truncated to 4000 chars.
  const window = local.map((m, i) => msg(`s-msg-${i}`, m.role, m.content.slice(0, 4000)));
  const merged = mergeTranscriptMessages(local, payload(10, window));
  assert.equal(merged, local);
});

test('messages that completed while the chat was away are filled in, in order', () => {
  const local = [
    msg('uuid-u0', 'user', 'first'),
    msg('uuid-a0', 'assistant', 'one'),
  ];
  const window = [
    msg('s-msg-0', 'user', 'first'),
    msg('s-msg-1', 'assistant', 'one'),
    msg('s-msg-2', 'user', 'second'),
    msg('s-msg-3', 'assistant', 'two'),
  ];
  const merged = mergeTranscriptMessages(local, payload(4, window));
  assert.deepEqual(merged.map(m => m.id), ['uuid-u0', 'uuid-a0', 's-msg-2', 's-msg-3']);
});

test('a missed message lands at its in-order position, not at the end', () => {
  const local = [
    msg('uuid-u0', 'user', 'first'),
    msg('uuid-a0', 'assistant', 'one'),
    msg('uuid-u1', 'user', 'third'),
  ];
  const window = [
    msg('s-msg-0', 'user', 'first'),
    msg('s-msg-1', 'assistant', 'one'),
    msg('s-msg-2', 'assistant', 'two (missed)'),
    msg('s-msg-3', 'user', 'third'),
  ];
  const merged = mergeTranscriptMessages(local, payload(4, window));
  assert.deepEqual(
    merged.map(m => m.content),
    ['first', 'one', 'two (missed)', 'third'],
  );
});

test('a shrunken history (cleared or rewound) lets the payload take over', () => {
  const local = [
    msg('uuid-u0', 'user', 'old prompt'),
    msg('uuid-a0', 'assistant', 'old answer'),
    msg('uuid-u1', 'user', 'older still'),
  ];
  const window = [msg('s-msg-0', 'user', 'fresh start')];
  const merged = mergeTranscriptMessages(local, payload(1, window));
  assert.deepEqual(merged.map(m => m.id), ['s-msg-0']);
});

test('the in-flight streaming bubble survives a merge', () => {
  const bubble = msg('uuid-live', 'assistant', 'partial…', { isStreaming: true });
  const local = [msg('uuid-u0', 'user', 'first'), bubble];
  const window = [msg('s-msg-0', 'user', 'first')];
  const merged = mergeTranscriptMessages(local, payload(1, window));
  assert.deepEqual(merged.map(m => m.id), ['uuid-u0', 'uuid-live']);
});

test('a streaming bubble is retired when the payload carries its completed twin', () => {
  const bubble = msg('uuid-live', 'assistant', 'final answer', { isStreaming: true });
  const local = [msg('uuid-u0', 'user', 'first'), bubble];
  const window = [
    msg('s-msg-0', 'user', 'first'),
    msg('s-msg-1', 'assistant', 'final answer'),
  ];
  const merged = mergeTranscriptMessages(local, payload(2, window));
  assert.deepEqual(merged.map(m => m.id), ['uuid-u0', 's-msg-1']);
});

test('identical repeated prompts match in order without duplication', () => {
  const local = [
    msg('uuid-u0', 'user', 'again'),
    msg('uuid-a0', 'assistant', 'one'),
    msg('uuid-u1', 'user', 'again'),
    msg('uuid-a1', 'assistant', 'two'),
  ];
  const window = local.map((m, i) => msg(`s-msg-${i}`, m.role, m.content));
  const merged = mergeTranscriptMessages(local, payload(4, window));
  assert.equal(merged, local);
});

test('local-only messages (steers, echoes) survive inside the merged history', () => {
  const steer = msg('uuid-steer', 'user', 'change direction', { delivery: 'discarded' });
  const local = [
    msg('uuid-u0', 'user', 'first'),
    msg('uuid-a0', 'assistant', 'one'),
    steer,
  ];
  const window = [
    msg('s-msg-0', 'user', 'first'),
    msg('s-msg-1', 'assistant', 'one'),
  ];
  const merged = mergeTranscriptMessages(local, payload(2, window));
  assert.deepEqual(merged.map(m => m.id), ['uuid-u0', 'uuid-a0', 'uuid-steer']);
  assert.equal(merged[2], steer);
});

test('an earlier identical answer does not retire a live reply', () => {
  const local = [
    msg('u0', 'user', 'first'), msg('a0', 'assistant', 'Done'),
    msg('u1', 'user', 'second'), msg('live', 'assistant', 'Done', { isStreaming: true }),
  ];
  assert.equal(mergeTranscriptMessages(local, payload(3, local.slice(0, 3))), local);
  const missed = msg('missing', 'assistant', 'other detail');
  const merged = mergeTranscriptMessages(local, payload(4, [local[0], missed, local[1], local[2]]));
  assert.deepEqual(merged.map(m => m.id), ['u0', 'missing', 'a0', 'u1', 'live']);
});

test('discarded follow-up cannot stand in for a later delivered prompt', () => {
  const local = [msg('first', 'user', 'start'), msg('discard', 'user', 'again', { delivery: 'discarded' })];
  const delivered = msg('sent', 'user', 'again');
  const merged = mergeTranscriptMessages(local, payload(2, [local[0], delivered]));
  assert.deepEqual(merged.map(m => m.id), ['first', 'discard', 'sent']);
});

test('unchanged tail can merge without touching older history', () => {
  const earlier = msg('older', 'user', 'old text');
  Object.defineProperty(earlier, 'isStreaming', { get() { throw new Error('scanned earlier history'); } });
  const local = [earlier, msg('a', 'assistant', 'last completed'), msg('live', 'assistant', 'partial', { isStreaming: true })];
  assert.equal(mergeTranscriptMessages(local, payload(2, [local[1]])), local);
});
