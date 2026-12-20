import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/desktopCommands.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const commands = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

test('quoted app switch targets parse under unicode regex rules', () => {
  assert.equal(commands.directAppSwitchTarget('switch to "Firefox"'), 'Firefox');
  assert.equal(commands.directAppSwitchTarget("switch to 'Visual Studio Code'"), 'Visual Studio Code');
  assert.equal(commands.directAppSwitchTarget('switch to Firefox'), 'Firefox');
});
