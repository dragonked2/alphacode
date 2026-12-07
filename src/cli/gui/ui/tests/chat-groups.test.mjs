import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/chatGroups.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { groupChatsByRecency } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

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
