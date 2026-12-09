import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/codeRun.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('only shell-like languages are runnable', () => {
  for (const lang of ['bash', 'SH', 'powershell', 'cmd', 'console', ' zsh ']) assert.equal(m.isRunnableLang(lang), true, lang);
  for (const lang of ['', 'html', 'rust', 'python', 'json']) assert.equal(m.isRunnableLang(lang), false, lang);
});

test('prompts are removed only when every line has one', () => {
  assert.equal(m.commandToRun('$ npm test\n$ npm run build\n'), 'npm test\nnpm run build');
  assert.equal(m.commandToRun('start login.html'), 'start login.html');
  assert.equal(m.commandToRun('$ echo hi\nhi'), '$ echo hi\nhi');
  assert.equal(m.commandToRun('  \n\n'), '');
});

test('durations read naturally', () => {
  assert.equal(m.formatRunDuration(40), '40 ms');
  assert.equal(m.formatRunDuration(2450), '2.5 s');
  assert.equal(m.formatRunDuration(42_000), '42 s');
  assert.equal(m.formatRunDuration(-1), '');
});
