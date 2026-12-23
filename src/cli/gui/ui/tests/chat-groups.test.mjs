import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/chatGroups.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { groupChatsByRecency, isValidChatTimestamp } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

// Local noon on a fixed day, so the day boundaries do not depend on the machine's time zone.
const now = new Date(2026, 11, 7, 12, 0, 0).getTime();
const at = (daysAgo, hour = 9) => new Date(2026, 11, 7 - daysAgo, hour, 0, 0).getTime();
const chat = (id, timestamp, pinned = false) => ({ id, timestamp, pinned });
const shape = sections => sections.map(s => [s.bucket, s.chats.map(c => c.id)]);

test('chats fall into pinned, today, yesterday, week and older', () => {
  const sections = groupChatsByRecency(
    [chat('p', at(30), true), chat('a', at(0, 8)), chat('b', at(1, 23)), chat('c', at(5)), chat('d', at(6)), chat('e', at(7)), chat('f', at(90))],
    now,
  );
  assert.deepEqual(shape(sections), [
    ['pinned', ['p']],
    ['today', ['a']],
    ['yesterday', ['b']],
    ['week', ['c', 'd']],
    ['older', ['e', 'f']],
  ]);
});

test('empty sections are left out and order inside a section is kept', () => {
  assert.deepEqual(shape(groupChatsByRecency([chat('x', at(0)), chat('y', at(0, 1))], now)), [['today', ['x', 'y']]]);
  assert.deepEqual(groupChatsByRecency([], now), []);
});

test('a chat with no timestamp is older, never today', () => {
  assert.deepEqual(shape(groupChatsByRecency([chat('z', 0)], now)), [['older', ['z']]]);
});

test('invalid timestamps are kept out of recent sections', () => {
  assert.equal(isValidChatTimestamp(0), false);
  assert.equal(isValidChatTimestamp(Number.NaN), false);
  assert.equal(isValidChatTimestamp(Number.POSITIVE_INFINITY), false);
  assert.equal(isValidChatTimestamp(8.64e15 + 1), false);
  assert.equal(isValidChatTimestamp(now), true);
  assert.deepEqual(
    shape(groupChatsByRecency([chat('nan', Number.NaN), chat('infinite', Number.POSITIVE_INFINITY)], now)),
    [['older', ['nan', 'infinite']]],
  );
});

test('recency buckets follow local midnight across clock changes', () => {
  const original = process.env.TZ;
  try {
    process.env.TZ = 'America/New_York';
    const spring = new Date(2026, 2, 9, 10).getTime();
    const fall = new Date(2026, 10, 2, 10).getTime();
    assert.deepEqual(shape(groupChatsByRecency([chat('late', new Date(2026, 2, 7, 23, 45).getTime())], spring)),
      [['week', ['late']]]);
    assert.deepEqual(shape(groupChatsByRecency([chat('early', new Date(2026, 10, 1, 0, 15).getTime())], fall)),
      [['yesterday', ['early']]]);
  } finally {
    if (original === undefined) delete process.env.TZ;
    else process.env.TZ = original;
  }
});
