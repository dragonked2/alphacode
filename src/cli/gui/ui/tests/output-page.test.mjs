import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/outputPage.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { OUTPUT_PAGE_SIZE: size, outputPage } = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);

test('paging preserves CRLF, surrogate pairs and all text across boundaries', () => {
  for (const separator of ['\r\n', '\u{1f4bb}', '\n']) {
    const text = 'x'.repeat(size - 1) + separator + 'y'.repeat(size * 3) + 'final line';
    const last = outputPage(text, 'last');
    const pages = Array.from({ length: last.count }, (_, i) => outputPage(text, i).content);
    assert.equal(pages.join(''), text);
    assert.ok(pages.every(page => page.length <= size + 512));
    assert.ok(!pages[0].endsWith('\r') && !/[\ud800-\udbff]$/.test(pages[0]));
    assert.ok(last.content.endsWith('final line'));
  }
});

test('shortened and empty outputs keep a valid page', () => {
  assert.deepEqual(outputPage('', 99), { index: 0, count: 1, content: '' });
  assert.equal(outputPage('a'.repeat(size), 'last').count, 1);
  assert.equal(outputPage('short', 12).content, 'short');
});
