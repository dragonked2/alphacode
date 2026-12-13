import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/steerQueue.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const { reconcileSteers } = mod;

function idGen() {
  let next = 0;
  return () => `steer-${++next}`;
}

test('queued steers appear as entries in send order', () => {
  const result = reconcileSteers([], [], ['first', 'second'], [], idGen());
  assert.deepEqual(result.entries.map(e => e.content), ['first', 'second']);
  assert.deepEqual(result.added.map(e => e.content), ['first', 'second']);
  assert.deepEqual(result.consumed, []);
  assert.deepEqual(result.discarded, []);
});

test('consumption transitions the oldest matching entry and keeps the rest queued', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['first', 'second'], [], gen);
  const result = reconcileSteers(queued.entries, [], ['second'], ['first'], gen);
  assert.deepEqual(result.consumed.map(e => e.content), ['first']);
  assert.equal(result.consumed[0].id, queued.entries[0].id);
  assert.deepEqual(result.entries.map(e => e.content), ['second']);
  assert.deepEqual(result.discarded, []);
  assert.deepEqual(result.injected, ['first']);
});

test('identical texts resolve in send order: the first queued is the first consumed', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['same', 'same'], [], gen);
  const [first, second] = queued.entries;
  assert.notEqual(first.id, second.id);
  const result = reconcileSteers(queued.entries, [], ['same'], ['same'], gen);
  assert.deepEqual(result.consumed.map(e => e.id), [first.id]);
  assert.deepEqual(result.entries.map(e => e.id), [second.id]);
});

test('clearing the queue discards every waiting entry and consumes none', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['first', 'second'], [], gen);
  const result = reconcileSteers(queued.entries, [], [], [], gen);
  assert.deepEqual(result.entries, []);
  assert.deepEqual(result.consumed, []);
  assert.deepEqual(result.discarded.map(e => e.content), ['first', 'second']);
});

test('a partial shrink without injection discards only the missing entry', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['gone', 'kept'], [], gen);
  const result = reconcileSteers(queued.entries, [], ['kept'], [], gen);
  assert.deepEqual(result.discarded.map(e => e.content), ['gone']);
  assert.deepEqual(result.entries.map(e => e.content), ['kept']);
});

test('injected-list reset at prompt rotation reports no phantom consumption', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['first'], [], gen);
  const consumed = reconcileSteers(queued.entries, [], [], ['first'], gen);
  assert.equal(consumed.consumed.length, 1);
  // Next turn: the injected list was folded into the record and reset.
  const rotated = reconcileSteers(consumed.entries, consumed.injected, [], [], gen);
  assert.deepEqual(rotated.consumed, []);
  assert.deepEqual(rotated.discarded, []);
  assert.deepEqual(rotated.injected, []);
});

test('a steer queued elsewhere still gets an entry, and its consumption is not invented', () => {
  const gen = idGen();
  const seen = reconcileSteers([], [], ['external'], [], gen);
  assert.deepEqual(seen.added.map(e => e.content), ['external']);
  // An injection we never mirrored (no entry) is ignored, not an error.
  const other = reconcileSteers([], [], [], ['phantom'], gen);
  assert.deepEqual(other.consumed, []);
});

test('a no-change snapshot is a no-op', () => {
  const gen = idGen();
  const queued = reconcileSteers([], [], ['first'], [], gen);
  const again = reconcileSteers(queued.entries, queued.injected, ['first'], [], gen);
  assert.deepEqual(again.added, []);
  assert.deepEqual(again.consumed, []);
  assert.deepEqual(again.discarded, []);
  assert.equal(again.entries[0], queued.entries[0]);
});

test('a missed queue snapshot consumes only unclaimed local sends once', () => {
  const gen = idGen();
  const first = reconcileSteers([], [], [], ['same', 'same', 'external'], gen, ['same']);
  assert.deepEqual(first.consumed.map(item => item.content), ['same']);
  const repeat = reconcileSteers([], first.injected, [], first.injected, gen, ['same']);
  assert.deepEqual(repeat.consumed, []);
});

test('mixed duplicate queues preserve FIFO delivery and original discard order', () => {
  const gen = idGen();
  const start = reconcileSteers([], [], ['a', 'b', 'a', 'c', 'b'], [], gen);
  const next = reconcileSteers(start.entries, [], ['a'], ['a', 'a'], gen, ['a']);
  assert.deepEqual(next.consumed, [start.entries[0], start.entries[2]]);
  assert.deepEqual(next.discarded, [start.entries[1], start.entries[3], start.entries[4]]);
  assert.deepEqual(next.entries, next.added);
  assert.equal(next.entries.length, 1);
});
