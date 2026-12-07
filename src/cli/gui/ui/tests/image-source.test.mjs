import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

// The image-list key is a pure, import-free helper; transpile it directly.
const source = await readFile(new URL('../src/utils/imageSource.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const url = 'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64');
const { imageListKey } = await import(url);

test('an empty or missing image list has an empty key', () => {
  assert.equal(imageListKey(undefined), '');
  assert.equal(imageListKey(null), '');
  assert.equal(imageListKey([]), '');
});

test('different images produce different keys', () => {
  const a = 'data:image/png;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
  const b = 'data:image/png;base64,BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB';
  assert.notEqual(imageListKey([a]), imageListKey([b]));
  assert.notEqual(imageListKey([a]), imageListKey([a, b]));
});

test('the same image list is stable across calls', () => {
  const list = ['data:image/png;base64,AAAA', 'data:image/jpeg;base64,BBBB'];
  assert.equal(imageListKey(list), imageListKey([...list]));
});