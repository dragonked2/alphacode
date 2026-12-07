import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/textDirection.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { textDirection } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('follows the first letter', () => {
  assert.equal(textDirection('مرحبا بك'), 'rtl');
  assert.equal(textDirection('Hello مرحبا'), 'ltr');
  assert.equal(textDirection('שלום'), 'rtl');
});

test('ignores digits, punctuation, markdown marks and emoji before the first letter', () => {
  assert.equal(textDirection('## 1. ملاحظات'), 'rtl');
  assert.equal(textDirection('- (Note) fine'), 'ltr');
  assert.equal(textDirection('✅ تم'), 'rtl');
});

test('ignores code and links', () => {
  assert.equal(textDirection('```php\n<?php echo 1;\n```\nتم إنشاء الملف'), 'rtl');
  assert.equal(textDirection('`ls` ثم انتظر'), 'rtl');
  assert.equal(textDirection('https://example.com تفاصيل'), 'rtl');
});

test('nothing to judge yet', () => {
  assert.equal(textDirection(''), null);
  assert.equal(textDirection('123 ...'), null);
  assert.equal(textDirection('```js\ncode only'), null);
});
