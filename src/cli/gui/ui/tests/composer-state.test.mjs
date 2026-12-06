import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/composerState.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const {
  PASTE_FOLD_MIN_CHARS,
  composerPrimaryAction,
  composedPromptBytes,
  shouldFoldPaste,
  utf8ByteLength,
} = mod;

test('primary action follows turn state and draft presence', () => {
  assert.equal(composerPrimaryAction(false, false), 'send');
  assert.equal(composerPrimaryAction(false, true), 'send');
  assert.equal(composerPrimaryAction(true, false), 'stop');
  assert.equal(composerPrimaryAction(true, true), 'queue');
});

test('large pastes fold only past the threshold', () => {
  assert.equal(shouldFoldPaste('x'.repeat(PASTE_FOLD_MIN_CHARS)), false);
  assert.equal(shouldFoldPaste('x'.repeat(PASTE_FOLD_MIN_CHARS + 1)), true);
});

test('part-based byte accounting matches the assembled prompt', () => {
  const draft = '  Explain this  ';
  const textPart = { name: 'Pasted content', bytes: utf8ByteLength('line one\nline two'), kind: 'text' };
  const imagePart = { name: 'diagram.png', bytes: 12345, kind: 'image' };
  const restoredPart = { name: 'old.png', bytes: 999, kind: 'restored-image' };
  const assembled = [
    'Explain this',
    `Attachment ${JSON.stringify(textPart.name)}\nline one\nline two`,
    `Image attachment ${JSON.stringify(imagePart.name)}`,
  ].join('\n\n');
  assert.equal(
    composedPromptBytes(draft, [textPart, imagePart, restoredPart]),
    utf8ByteLength(assembled),
  );
  assert.equal(composedPromptBytes('', []), 0);
});
