import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/modelPreference.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const memory = () => {
  const map = new Map();
  return { getItem: k => map.get(k) ?? null, setItem: (k, v) => void map.set(k, v) };
};

test('a saved choice round-trips with its route', () => {
  const s = memory();
  m.savePreferredModel(s, { model: 'deepseek-v4', route: { provider: 'tokenharbor', method: 'api' } });
  assert.deepEqual(m.loadPreferredModel(s), { model: 'deepseek-v4', route: { provider: 'tokenharbor', method: 'api' } });
});

test('corrupt or empty storage gives no preference', () => {
  assert.equal(m.loadPreferredModel(memory()), null);
  assert.equal(m.loadPreferredModel({ getItem: () => '{bad' }), null);
  assert.equal(m.loadPreferredModel({ getItem: () => '{"model":"  "}' }), null);
  assert.equal(m.loadPreferredModel(undefined), null);
});

test('only moves a chat to a model it can serve', () => {
  const pref = { model: 'b' };
  assert.equal(m.needsPreferredModel(pref, 'graphrouter', ['graphrouter', 'b']), true);
  assert.equal(m.needsPreferredModel(pref, 'b', ['graphrouter', 'b']), false);
  assert.equal(m.needsPreferredModel(pref, 'graphrouter', ['graphrouter']), false);
  assert.equal(m.needsPreferredModel(pref, '', ['b']), false);
  assert.equal(m.needsPreferredModel(null, 'graphrouter', ['b']), false);
});

test('per-workspace preferences isolate projects while falling back to the global pick', () => {
  const s = memory();
  m.savePreferredModel(s, { model: 'claude-sonnet' }, 'C:\\Projects\\Alpha');
  m.savePreferredModel(s, { model: 'gemini-2.5-pro' }, 'C:\\Projects\\Beta');
  assert.deepEqual(m.loadPreferredModel(s, 'c:/projects/alpha/'), { model: 'claude-sonnet' });
  assert.deepEqual(m.loadPreferredModel(s, 'C:\\Projects\\Beta'), { model: 'gemini-2.5-pro' });
  // A brand-new workspace with no saved pick inherits the most recent global choice.
  assert.deepEqual(m.loadPreferredModel(s, 'C:\\Projects\\Gamma'), { model: 'gemini-2.5-pro' });
});
