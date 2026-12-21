import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/workbench/rankSlashCommands.ts', import.meta.url), 'utf8');
const menuSource = await readFile(new URL('../src/components/workbench/SlashCommandsMenu.tsx', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { clampSlashCommandIndex, rankSlashCommands } = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

const commands = [
  ['/desktop', 'clear element_id'],
  ['/clear', 'Reset conversation messages'],
  ['/cls', 'Clear the view only'],
  ['/unclear', ''],
  ['/clear-cache', ''],
  ['/boost', 'Deep Reasoning'],
].map(([command, descEn]) => ({ command, name: command.slice(1), descEn, descAr: 'شرح الأمر' }));
const results = (query, localizedNames) => rankSlashCommands(commands, query, localizedNames).map(cmd => cmd.command);

test('exact and prefix commands precede incidental help text hits', () => {
  assert.deepEqual(results('clear'), ['/clear', '/clear-cache', '/unclear', '/desktop', '/cls']);
  assert.deepEqual(results('cl'), ['/clear', '/cls', '/clear-cache', '/unclear', '/desktop']);
});

test('empty searches retain catalog order and translated names are searchable', () => {
  assert.deepEqual(results(''), commands.map(cmd => cmd.command));
  assert.deepEqual(results('مسح', { '/clear': 'مسح الجلسة' }), ['/clear']);
  assert.deepEqual(results('معمق', { '/boost': 'تفكير معمّق' }), ['/boost']);
  assert.deepEqual(results('missing'), []);
});

test('selected command stays in range when results shrink or disappear', () => {
  assert.equal(clampSlashCommandIndex(4, 2), 1);
  assert.equal(clampSlashCommandIndex(1, 3), 1);
  assert.equal(clampSlashCommandIndex(-2, 3), 0);
  assert.equal(clampSlashCommandIndex(4, 0), 0);
});

test('slash command no-match hint names available recovery actions', () => {
  assert.match(menuSource, /No matching commands\. Keep typing to refine, or press Esc to dismiss\./);
});
