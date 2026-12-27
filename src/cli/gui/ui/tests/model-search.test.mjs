import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/modelChoices.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const choice = (id, provider, method, extra = {}) => ({
  key: `${id}|${provider}|${method}`,
  id,
  name: id,
  label: id,
  provider,
  route: { provider, method },
  badges: [],
  configured: method.startsWith('openai-compatible:'),
  current: false,
  ...extra,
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

test('configured-but-inactive provider visible unfiltered, pinned above generic catalog', () => {
  const choices = m.buildModelChoices({
    model: 'model-v4-pro',
    provider: 'Provider B',
    effort: 'auto',
    models: [],
    modelOptions: [
      { id: 'vendor/model-flash', provider: 'auto', routes: [{ provider: 'auto', method: 'provider-router' }] },
      { id: 'model-flash', provider: 'Provider A', routes: [{ provider: 'Provider A', method: 'openai-compatible:provider-a' }] },
      { id: 'model-v4-pro', provider: 'Provider B', routes: [{ provider: 'Provider B', method: 'openai-compatible:provider-b' }] },
      // Same model id on the inactive provider must not steal the marker.
      { id: 'model-v4-pro', provider: 'Provider A', routes: [{ provider: 'Provider A', method: 'openai-compatible:provider-a' }] },
    ],
  });
  const unfiltered = m.searchModelChoices(choices, '');
  // Current first, then configured (inactive Provider A included), generic last.
  assert.equal(unfiltered[0].provider, 'Provider B');
  assert.equal(unfiltered[0].current, true);
  assert.ok(unfiltered.some(c => c.provider === 'Provider A' && c.id === 'model-flash'));
  assert.equal(unfiltered.at(-1).provider, 'auto');
  assert.equal(unfiltered.filter(c => c.current).length, 1);
  // Searchable by provider+model while another provider is active.
  assert.deepEqual(
    m.searchModelChoices(choices, 'provider-a flash').map(c => c.provider),
    ['Provider A'],
  );
});

test('unfiltered list collapses effort variants and hides batch', () => {
  const choices = [
    choice('model-flash (low)', 'Provider A', 'openai-compatible:provider-a'),
    choice('model-flash (high)', 'Provider A', 'openai-compatible:provider-a'),
    choice('model-flash:batch', 'Provider A', 'openai-compatible:provider-a'),
  ];
  const out = m.searchModelChoices(choices, '');
  assert.deepEqual(out.map(c => c.id), ['model-flash (high)']);
});
