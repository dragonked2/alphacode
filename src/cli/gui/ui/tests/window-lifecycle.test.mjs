import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/windowLifecycle.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { handleDesktopClose } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('cancelling native close preserves unsaved edits and keeps the window open', () => {
  const events = [];
  handleDesktopClose({
    hasUnsavedEdits: true,
    confirmDiscard: () => false,
    flushDrafts: () => events.push('flush'),
    postMessage: message => events.push(message),
  });
  assert.deepEqual(events, ['close-cancelled']);
});

test('native close flushes drafts before confirming and prompts only for unsaved edits', () => {
  for (const dirty of [true, false]) {
    const events = [];
    handleDesktopClose({
      hasUnsavedEdits: dirty,
      confirmDiscard: () => { events.push('confirm'); return true; },
      flushDrafts: () => events.push('flush'),
      postMessage: message => events.push(message),
    });
    assert.deepEqual(events, [...(dirty ? ['confirm'] : []), 'flush', 'close-confirmed']);
  }
});

test('a close preparation failure cancels the native request so it can be retried', () => {
  const events = [];
  assert.throws(() => handleDesktopClose({
    hasUnsavedEdits: false,
    confirmDiscard: () => true,
    flushDrafts: () => { throw new Error('prepare failed'); },
    postMessage: message => events.push(message),
  }), /prepare failed/);
  assert.deepEqual(events, ['close-cancelled']);
});
