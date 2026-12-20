import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/tools/catalogWindow.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { getCatalogWindow } = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

test('virtual windows keep every tool reachable across viewport widths and scroll positions', () => {
  const itemCount = 1003;
  const viewportHeight = 620;
  const rowHeight = 168;
  const gap = 14;
  for (const columns of [1, 2, 3]) {
    const stride = rowHeight + gap;
    for (let top = 0; top <= Math.ceil(itemCount / columns) * stride; top += 37) {
      const window = getCatalogWindow(itemCount, columns, top, viewportHeight, rowHeight, gap);
      const lastVisible = Math.min(itemCount, window.lastIndex);
      const firstVisible = Math.min(itemCount, window.firstIndex);
      assert.ok(firstVisible <= itemCount);
      assert.ok(lastVisible >= firstVisible);
      assert.ok(lastVisible - firstVisible <= (Math.ceil(viewportHeight / stride) + 3) * columns);
      if (top < Math.ceil(itemCount / columns) * stride) {
        assert.ok(lastVisible > firstVisible, `expected mounted tools at ${columns} columns, scrollTop ${top}`);
      }
    }
    const visited = new Set();
    for (let top = 0; top <= Math.ceil(itemCount / columns) * stride; top += 37) {
      const window = getCatalogWindow(itemCount, columns, top, viewportHeight, rowHeight, gap);
      for (let index = window.firstIndex; index < Math.min(itemCount, window.lastIndex); index++) visited.add(index);
    }
    assert.equal(visited.size, itemCount);
  }
});

test('small result sets preserve the full range and negative scroll values are clamped', () => {
  assert.deepEqual(getCatalogWindow(12, 3, 0, 500, 168, 14), {
    firstRow: 0, lastRow: 4, firstIndex: 0, lastIndex: 12, rowCount: 4,
  });
  assert.equal(getCatalogWindow(100, 1, -500, 200, 168, 14).firstRow, 0);
});
