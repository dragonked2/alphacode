import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

// Image comparison is a pure, import-free helper; transpile it directly.
const source = await readFile(new URL('../src/utils/imageSource.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const url = 'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64');
const { sameImageSources } = await import(url);

test('empty and missing image lists compare equally', () => {
  assert.equal(sameImageSources(undefined, null), true);
  assert.equal(sameImageSources(null, []), true);
  assert.equal(sameImageSources([], undefined), true);
});

test('different images and list order remain distinct', () => {
  const a = 'data:image/png;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
  const b = 'data:image/png;base64,BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB';
  assert.equal(sameImageSources([a], [b]), false);
  assert.equal(sameImageSources([a], [a, b]), false);
  assert.equal(sameImageSources([a, b], [b, a]), false);
});

test('equal image values compare equally in separate arrays', () => {
  const list = ['data:image/png;base64,AAAA', 'data:image/jpeg;base64,BBBB'];
  assert.equal(sameImageSources(list, [...list]), true);
});

test('same-length images with identical suffixes must not hide a pixel change', () => {
  const suffix = 'A'.repeat(64);
  const a = `data:image/png;base64,AAAA${suffix}`;
  const b = `data:image/png;base64,BBBB${suffix}`;
  assert.equal(a.length, b.length);
  assert.equal(a.slice(-32), b.slice(-32));
  assert.equal(sameImageSources([a], [b]), false);
});
