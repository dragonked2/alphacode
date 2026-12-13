// Run from an installed GUI checkout. See docs/engineering/interactive-perf-validation.md.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { cpus } from 'node:os';
import ts from 'typescript';

const [baselinePath, candidatePath, sampleArg = '160', ...extra] = process.argv.slice(2);
const samples = Number(sampleArg);
if (!baselinePath || !candidatePath || extra.length || !Number.isSafeInteger(samples) ||
    samples < 100 || samples > 10_000) {
  console.error('Usage: node bench/transcript-merge.mjs BASELINE_TS CANDIDATE_TS [100..10000 samples]');
  process.exit(2);
}

async function loadMerge(path) {
  const input = await readFile(resolve(path), 'utf8');
  const { outputText } = ts.transpileModule(input, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  const url = 'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64');
  const { mergeTranscriptMessages } = await import(url);
  assert.equal(typeof mergeTranscriptMessages, 'function', path);
  return mergeTranscriptMessages;
}

const baseline = await loadMerge(baselinePath);
const candidate = await loadMerge(candidatePath);
const message = (id, role, content, isStreaming) => Object.freeze({
  id, role, content, ...(isStreaming ? { isStreaming } : {}),
});
const windowSize = 40;
const warmup = 24;

function cases(count) {
  // Unique text per row; some server-rendered messages are truncated.
  const local = Object.freeze(Array.from({ length: count }, (_, i) =>
    message(`local-${i}`, i % 2 ? 'assistant' : 'user',
      `Message ${i}: ` + 'x'.repeat(i % 7 === 0 ? 4_200 : 96)),
  ));
  const recent = local.slice(-windowSize);
  const stale = local.slice(30, 30 + windowSize);
  const appended = message('server-new', 'user', 'New server-only prompt');
  const repeated = Object.freeze(local.map((row, i) =>
    i % 6 === 0 ? message(row.id, row.role, 'Continue') : row,
  ));
  const replacement = Object.freeze(Array.from({ length: windowSize }, (_, i) =>
    message(`replacement-${i}`, i % 2 ? 'assistant' : 'user', `Replacement row ${i}`),
  ));
  const running = message('local-stream', 'assistant', 'An unfinished local reply', true);
  const localWithStream = Object.freeze([...local, running]);
  const serverCopy = ({ id, role, content }) => message(
    `snapshot-${id}`, role, content.slice(0, 4_000),
  );
  const snapshot = (rows, messageCount) =>
    Object.freeze({ messageCount, messages: Object.freeze(rows) });
  return [
    ['unchanged', local, snapshot(recent.map(serverCopy), count), local],
    ['appended', local, snapshot([...recent.slice(1).map(serverCopy), appended], count + 1),
      [...local, appended]],
    ['stale', local, snapshot(stale.map(serverCopy), 30 + windowSize), local],
    ['repeated_prompts', repeated, snapshot(repeated.slice(-windowSize).map(serverCopy), count),
      repeated],
    ['replacement', local, snapshot(replacement, windowSize), replacement],
    ['in_flight', localWithStream, snapshot(recent.map(serverCopy), count), localWithStream],
  ];
}

function assertResult(merge, local, payload, expected, label) {
  const output = merge(local, payload);
  if (expected === local) assert.strictEqual(output, local, label + ': reused original array');
  assert.equal(output.length, expected.length, label + ': length');
  // Confirm ordering, full text, and original row identity, not only length.
  for (let i = 0; i < expected.length; i++) {
    assert.ok(output[i] === expected[i], label + ': message identity/order at ' + i);
  }
}

let consumed = 0;
function measure(merge, local, payload) {
  const start = performance.now();
  const output = merge(local, payload);
  const duration = performance.now() - start;
  consumed += output.length;
  return duration;
}

function summary(values) {
  values.sort((a, b) => a - b);
  const rank = q => Number(values[Math.ceil(values.length * q) - 1].toPrecision(6));
  return { p50_ms: rank(0.50), p95_ms: rank(0.95), p99_ms: rank(0.99) };
}

const rows = [];
for (const history of [1_500, 5_000, 10_000]) {
  for (const [scenario, local, payload, expected] of cases(history)) {
    const label = `${scenario}, ${history} history rows`;
    assertResult(baseline, local, payload, expected, 'baseline ' + label);
    assertResult(candidate, local, payload, expected, 'candidate ' + label);
    const baselineMs = [];
    const candidateMs = [];
    for (let round = 0; round < warmup + samples; round++) {
      // Alternate order to spread second-call and thermal effects across variants.
      let before, after;
      if (round % 2) {
        after = measure(candidate, local, payload);
        before = measure(baseline, local, payload);
      } else {
        before = measure(baseline, local, payload);
        after = measure(candidate, local, payload);
      }
      if (round >= warmup) {
        baselineMs.push(before);
        candidateMs.push(after);
      }
    }
    rows.push({ history, scenario, baseline: summary(baselineMs), candidate: summary(candidateMs) });
  }
}

console.log(JSON.stringify({
  benchmark: 'synthetic transcript merge CPU latency, no render or provider calls',
  node: process.version,
  typescript: ts.version,
  platform: `${process.platform}-${process.arch}`,
  cpu: cpus()[0]?.model ?? 'unknown',
  baseline_path: baselinePath,
  candidate_path: candidatePath,
  server_window_rows: windowSize,
  warmup_calls_per_variant_per_case: warmup,
  measured_calls_per_variant_per_case: samples,
  percentile_method: 'nearest-rank',
  consumed_rows: consumed,
  rows,
}, null, 2));
