import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/streamingRender.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { streamingParseDelay, shouldAnimateEnter, STREAMING_PARSE_FLOOR_MS } =
  await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const view = await readFile(new URL('../src/components/views/ConversationView.tsx', import.meta.url), 'utf8');
const css = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
const toolCard = await readFile(new URL('../src/components/tools/ToolCallsCard.tsx', import.meta.url), 'utf8');

test('streaming markdown parse is throttled at every size, settled text is immediate', () => {
  // Regression: replies under 2 KiB re-parsed per frame (delay 0), so partial
  // tables/fences collapsed and re-expanded — the reported flashing.
  for (const length of [0, 10, 500, 2047, 2048, 16000, 65536, 500000]) {
    assert.ok(streamingParseDelay(length, true) >= STREAMING_PARSE_FLOOR_MS, `length ${length}`);
    assert.equal(streamingParseDelay(length, false), 0, `settled length ${length}`);
  }
  assert.ok(streamingParseDelay(100000, true) > streamingParseDelay(100, true));
});

test('streaming segments never play the enter fade', () => {
  // A new segment id is minted at each tool boundary; animating it flashed
  // once per segment in tool-heavy turns.
  assert.equal(shouldAnimateEnter(true, false, false), false);
  assert.equal(shouldAnimateEnter(false, false, false), true);
  assert.equal(shouldAnimateEnter(false, true, false), false);
  assert.equal(shouldAnimateEnter(false, false, true), false);
  assert.match(view, /entering=\{shouldAnimateEnter\(msg\.isStreaming/);
  assert.match(view, /const delay = streamingParseDelay\(content\.length, enabled\)/);
});

test('transcript has one scroll owner and the streaming row is not size-estimated', () => {
  assert.match(css, /\.ac-transcript, \.ac-transcript-content \{ overflow-anchor: none; \}/);
  assert.match(css, /data-streaming="true"\] \{\s*content-visibility: visible;/);
  assert.match(view, /data-streaming=\{message\.isStreaming \|\| undefined\}/);
});

test('calm indicators: no pulsing composer border, shallow caret, reserved rows', () => {
  assert.match(css, /\.ac-composer-editor\[data-busy\] \{\s*animation: none;/);
  assert.match(css, /@keyframes acStreamCaret/);
  assert.doesNotMatch(view, /copyPulse 0\.7s/);
  assert.match(css, /\.ac-pending-indicator \{\s*min-block-size:/);
  assert.match(css, /font-variant-numeric: tabular-nums/);
});

test('tool calls card is memoized so text ticks do not repaint it', () => {
  assert.match(toolCard, /export const ToolCallsCard = memo\(function ToolCallsCard/);
});
