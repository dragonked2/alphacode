import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/modelChoices.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const choice = (id, provider, method) => ({
  key: `${id}|${provider}|${method}`,
  id,
  name: id,
  label: id,
  provider,
  route: { provider, method },
  badges: [],
});

const catalog = [
  choice('vendor/model-v4-flash', 'auto', 'provider-router'),
  choice('model-v4-flash', 'Provider A', 'openai-compatible:provider-a'),
  choice('model-v4-flash:batch', 'Provider A', 'openai-compatible:provider-a'),
  choice('model-v4-pro', 'Provider B', 'openai-compatible:provider-b'),
];

test('provider token scopes to that provider only', () => {
  const out = m.searchModelChoices(catalog, 'provider-a flash');
  assert.deepEqual(out.map(c => c.provider), ['Provider A']);
  assert.equal(m.modelSearchScope(catalog, 'provider-a flash'), 'providera');
});

test('concatenated query matches segmented model id, batch hidden', () => {
  const out = m.searchModelChoices(catalog, 'modelflash');
  assert.ok(out.length >= 1);
  assert.ok(out.every(c => !c.id.includes(':batch')));
  assert.ok(out.every(c => c.id.includes('flash')));
});

test('configured custom-provider route ranks first', () => {
  const out = m.searchModelChoices(catalog, 'flash');
  assert.equal(out[0].provider, 'Provider A');
});

test('multi-token AND semantics', () => {
  assert.deepEqual(m.searchModelChoices(catalog, 'flash pro'), []);
});
