import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/sessionExport.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { copySessionMarkdown } = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);

test('copy succeeds only after the complete exported transcript reaches the clipboard', async () => {
  const transcript = '## You\n\nراجع هذا الملف\n\n## AlphaCode\n\n```rs\nfn main() {}\n```';
  let copied;
  assert.equal(await copySessionMarkdown(async () => transcript, async text => {
    copied = text;
    return true;
  }), 'copied');
  assert.equal(copied, transcript);
});

test('empty exports never access the clipboard', async () => {
  assert.equal(await copySessionMarkdown(async () => ' \n ', async () => {
    assert.fail('empty transcript must not replace clipboard contents');
  }), 'empty');
});

test('engine failure does not overwrite the clipboard or pretend success', async () => {
  assert.equal(await copySessionMarkdown(async () => { throw new Error('offline'); }, async () => {
    assert.fail('failed export must not access clipboard');
  }), 'export-failed');
});

test('clipboard rejection and unavailable fallback both remain retryable failures', async () => {
  for (const copy of [async () => false, async () => { throw new Error('denied'); }]) {
    assert.equal(await copySessionMarkdown(async () => 'saved transcript', copy), 'clipboard-failed');
  }
  assert.equal(await copySessionMarkdown(async () => 'saved transcript', async () => true), 'copied');
});
