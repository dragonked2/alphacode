import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/sidebarWidth.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('keeps in-range widths', () => assert.equal(m.clampSidebarWidth(300), 300));
test('clamps to min and max', () => {
  assert.equal(m.clampSidebarWidth(10), m.SIDEBAR_MIN_WIDTH);
  assert.equal(m.clampSidebarWidth(5000), m.SIDEBAR_MAX_WIDTH);
});
test('non-finite falls back to default', () => assert.equal(m.clampSidebarWidth(NaN), m.SIDEBAR_DEFAULT_WIDTH));
