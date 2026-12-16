import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/outputPage.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { OUTPUT_PAGE_SIZE: size, outputPage, outputPageAt, findOutput, outputHighlight } = await import(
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

test('search walks exact matches in either direction and wraps at offset zero', () => {
  const log = 'FAIL ' + 'x'.repeat(size * 3) + ' FAIL';
  const last = log.length - 4;
  assert.deepEqual(findOutput(log, 'FAIL', null, false), { offset: 0, page: 0, wrapped: false });
  assert.deepEqual(findOutput(log, 'FAIL', 0, true), { offset: last, page: 3, wrapped: true });
  assert.equal(findOutput(log, 'FAIL', null, true).offset, last);
  assert.equal(findOutput(log, 'FAIL', last, false).offset, 0);
  assert.equal(findOutput(log, 'fail', null, false), null);
  assert.equal(findOutput(log, '', null, false), null);
});

test('a hit remains whole across a hard boundary and follows shifted line breaks', () => {
  const text = 'a'.repeat(size - 2) + 'FAIL' + 'b'.repeat(size);
  const hit = findOutput(text, 'FAIL', null, false);
  assert.equal(hit.page, 0);
  const view = outputHighlight(text, hit.page, hit.offset, 'FAIL');
  assert.equal(view.before + 'FAIL' + view.after, text.slice(0, size + 2));
  const shifted = 'a'.repeat(size - 10) + '\r\nFAIL' + 'b'.repeat(size);
  const next = findOutput(shifted, 'FAIL', null, false);
  assert.equal(next.page, 1);
  assert.equal(outputHighlight(shifted, next.page, next.offset, 'FAIL').before, '');
  assert.equal(outputHighlight('new output', next.page, next.offset, 'FAIL'), null);
});

test('a selected result follows its line when streaming creates another page', () => {
  const initial = 'a'.repeat(size - 10) + '\nFAIL';
  const hit = findOutput(initial, 'FAIL', null, false);
  assert.equal(hit.page, 0);
  const grown = initial + '123456';
  const page = outputPageAt(grown, hit.offset);
  assert.equal(page, 1);
  assert.equal(outputHighlight(grown, page, hit.offset, 'FAIL').before, '');
});
