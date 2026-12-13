import { readFile } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';
import ts from 'typescript';

// CPU microbenchmark only: no claims about complete frame or startup latency.
const source = await readFile(new URL('../src/data/toolsRegistry.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { TOOLS_DATABASE, getToolById } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));
const queries = [...TOOLS_DATABASE.map(tool => tool.id.toUpperCase()), 'unknown-tool'];
const scan = id => TOOLS_DATABASE.find(tool => tool.id.toLowerCase() === id.toLowerCase());
const iterations = 100_000;
let checksum = 0;
function median(fn) {
  const samples = [];
  for (let round = 0; round < 9; round++) {
    const started = performance.now();
    for (let index = 0; index < iterations; index++) {
      checksum += fn(queries[index % queries.length]) ? 1 : 0;
    }
    samples.push(performance.now() - started);
  }
  return samples.sort((a, b) => a - b)[4];
}
median(scan);
median(getToolById);
const scanMs = median(scan);
const indexedMs = median(getToolById);
console.log(JSON.stringify({
  node: process.version,
  tools: TOOLS_DATABASE.length,
  iterations,
  samples: 9,
  scanMedianMs: scanMs,
  indexedMedianMs: indexedMs,
  ratio: scanMs / indexedMs,
  checksum,
}, null, 2));
