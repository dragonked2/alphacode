import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/commandSearch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { searchCommands } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const base = { nameEn: 'Open', nameAr: 'فتح', descAr: '', descEn: '', category: 'Navigation' };
const commands = [{ ...base, slash: '/open-folder' }, { ...base, slash: '/open' }];

test('exact slash matches lead the list, preserving alternatives and catalog order', () => {
  const results = searchCommands(commands, 'All', ' /OPEN project ');
  assert.deepEqual(results.map(c => c.slash), ['/open', '/open-folder']);
  assert.equal(commands[0].slash, '/open-folder');
});

test('category filters apply to exact matches and Arabic searches', () => {
  assert.deepEqual(searchCommands(commands, 'System', '/open'), []);
  assert.deepEqual(searchCommands(commands, 'Navigation', 'فتح'), commands);
});
