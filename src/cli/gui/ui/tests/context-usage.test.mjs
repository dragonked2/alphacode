import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/contextUsage.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { contextUsagePercent, contextProgressPercent } = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);

test('context labels preserve actual over-limit usage while progress values stay bounded', () => {
  assert.equal(contextUsagePercent(84_000, 200_000), 42);
  assert.equal(contextUsagePercent(205_000, 200_000), 103);
  assert.equal(contextProgressPercent(103), 100);
  assert.equal(contextProgressPercent(-4), 0);
});

test('invalid context metrics produce a safe unavailable-meter value', () => {
  assert.equal(contextUsagePercent(10, 0), 0);
  assert.equal(contextUsagePercent(Number.NaN, 200_000), 0);
  assert.equal(contextProgressPercent(Number.NaN), 0);
});

test('composer context indicator is wired from bridge telemetry through App props', async () => {
  const [app, composer] = await Promise.all([
    readFile(new URL('../src/App.tsx', import.meta.url), 'utf8'),
    readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8'),
  ]);
  assert.ok(app.includes('bridge.onTokenMetrics(setTokenMetrics)'), 'App must subscribe to bridge telemetry');
  assert.ok(app.includes('contextUsed={'), 'App must pass contextUsed to Composer');
  assert.ok(app.includes('contextLimit={tokenMetrics.contextMax}'), 'App must pass contextLimit');
  assert.ok(composer.includes('contextUsed?: number | null'), 'Composer prop typed');
  assert.ok(composer.includes("t('composerContextUsage'"), 'indicator label from catalog');
  assert.ok(composer.includes('role="progressbar"'), 'indicator is an accessible progressbar');
});
