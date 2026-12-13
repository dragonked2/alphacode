import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/data/toolsRegistry.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { TOOLS_DATABASE, getToolById } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('tool cards resolve every catalog tool with case-insensitive identity', () => {
  for (const tool of TOOLS_DATABASE) {
    const expected = TOOLS_DATABASE.find(entry => entry.id.toLowerCase() === tool.id.toLowerCase());
    assert.equal(getToolById(tool.id), expected);
    assert.equal(getToolById(tool.id.toUpperCase()), expected);
  }
  for (const missing of ['', 'unknown-tool', '__proto__', 'constructor']) {
    assert.equal(getToolById(missing), undefined);
  }
});
