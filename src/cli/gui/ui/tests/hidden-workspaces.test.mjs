import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/hiddenWorkspaces.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { parseHiddenWorkspaces } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('nothing stored means nothing hidden', () => {
  assert.deepEqual(parseHiddenWorkspaces(null), []);
  assert.deepEqual(parseHiddenWorkspaces(''), []);
});

test('a stored list of paths is read back', () => {
  assert.deepEqual(parseHiddenWorkspaces(JSON.stringify(['C:/a', '/home/b'])), ['C:/a', '/home/b']);
});

test('corrupt or wrongly shaped storage is ignored, not thrown', () => {
  assert.deepEqual(parseHiddenWorkspaces('{oops'), []);
  assert.deepEqual(parseHiddenWorkspaces('{"a":1}'), []);
  assert.deepEqual(parseHiddenWorkspaces('["ok", 5, null, "  ", "also"]'), ['ok', 'also']);
});
