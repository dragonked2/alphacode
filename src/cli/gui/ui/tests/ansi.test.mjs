import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/ansi.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { parseAnsi } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('ANSI resets independently restore weight and foreground', () => {
  const parts = parseAnsi('\x1b[1;31merror\x1b[22m regular\x1b[39m plain\x1b[m end');
  assert.deepEqual(parts, [
    { text: 'error', className: 'text-[var(--ac-danger)] font-semibold' },
    { text: ' regular', className: 'text-[var(--ac-danger)]' },
    { text: ' plain end', className: '' },
  ]);
});

test('unsupported extended color components never become styles', () => {
  for (const sequence of ['38;2;1;31;4', '48;2;1;31;4', '58;2;1;31;4', '38;5;31']) {
    assert.deepEqual(parseAnsi(`\x1b[${sequence}mhello`), [{ text: 'hello', className: '' }]);
  }
  assert.equal(parseAnsi('\x1b[38;2;1;31;4;1mhello')[0].className, 'font-semibold');
});

test('terminal metadata is removed while hyperlink labels and Unicode survive', () => {
  const output = '\x1b]0;window title\x07\x1b[2K\x1b]8;;https://example.com\x1b\\مرحبا 👩🏽‍💻\x1b]8;;\x1b\\';
  assert.deepEqual(parseAnsi(output), [{ text: 'مرحبا 👩🏽‍💻', className: '' }]);
});

test('plain output remains literal text, including markup', () => {
  assert.deepEqual(parseAnsi('<script>alert(1)</script>\n'), [
    { text: '<script>alert(1)</script>\n', className: '' },
  ]);
  assert.deepEqual(parseAnsi(''), []);
});
