// Run after installing the GUI dependencies: node scripts/bench-gui-search.mjs
// Measures search CPU work only; no model calls or production session data.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { performance } from 'node:perf_hooks';

const require = createRequire(new URL('../src/cli/gui/ui/package.json', import.meta.url));
const ts = require('typescript');
const source = await readFile(new URL('../src/cli/gui/ui/src/utils/conversationSearch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { ConversationSearch } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const history = Array.from({ length: 1500 }, (_, index) => ({
  id: String(index),
  content: (`Completed Reply ${index} build RESULTS and status notes. `).repeat(160),
}));
const cached = new ConversationSearch();
cached.find(history, 'results');
const snapshots = Array.from({ length: 80 }, (_, index) => [
  ...history, { id: 'live', content: `RESULTS ${index}` },
]);

function measure(find) {
  const elapsed = [];
  for (const messages of snapshots) {
    const started = performance.now();
    const result = find(messages, 'results');
    elapsed.push(performance.now() - started);
    assert.equal(result.length, 1501);
    assert.equal(result[0], '0');
    assert.equal(result.at(-1), 'live');
  }
  elapsed.sort((a, b) => a - b);
  return { median_ms: +elapsed[40].toFixed(3), p95_ms: +elapsed[76].toFixed(3) };
}

console.log(JSON.stringify({
  completed_messages: history.length,
  text_bytes: history.reduce((total, message) => total + Buffer.byteLength(message.content), 0),
  updates: snapshots.length,
  baseline: measure((messages, query) => messages.filter(message => message.content.toLowerCase().includes(query)).map(message => message.id)),
  cached: measure((messages, query) => cached.find(messages, query)),
}, null, 2));
