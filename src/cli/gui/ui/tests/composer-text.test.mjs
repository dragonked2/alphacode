import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/composerText.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { insertFileMention } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('file mentions preserve replacement metacharacters and text after the caret', () => {
  const path = "src/$&-$`-$'-$$.rs";
  const prefix = 'راجع 👩🏽‍💻 @sr';
  const result = insertFileMention(prefix + '\nkeep this', prefix.length, path);
  assert.equal(result.text, `راجع 👩🏽‍💻 @${path} \nkeep this`);
  assert.equal(result.caret, `راجع 👩🏽‍💻 @${path} `.length);
});

test('stale file suggestions cannot replace unrelated text at a moved caret', () => {
  assert.equal(insertFileMention('hello @src', 3, 'file.rs'), null);
  assert.equal(insertFileMention('hello @src ', 11, 'file.rs'), null);
  assert.equal(insertFileMention('@src', -1, 'file.rs'), null);
  assert.equal(insertFileMention('@src', 50, 'file.rs'), null);
});
