import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});

async function loadBridge(testName) {
  const url = 'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64');
  return (await import(url + '#' + testName)).bridge;
}

test('a slow status response does not queue additional polls', async t => {
  const bridge = await loadBridge('polling');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => sent.push(JSON.parse(wire)),
  };

  bridge.pollStatus();
  bridge.pollStatus();
  bridge.pollStatus();
  assert.equal(sent.length, 1);

  bridge.handleBackendResponse({ request_id: sent[0].request_id, ok: true });
  bridge.pollStatus();
  assert.equal(sent.length, 2);
  assert.notEqual(sent[0].request_id, sent[1].request_id);
});

test('model snapshots clear stale choices and distinguish an unavailable catalog', async t => {
  const bridge = await loadBridge('catalog');
  t.after(() => bridge.stopPolling());
  bridge.handleBackendResponse({
    model: 'example',
    provider: 'local',
    models: ['example'],
    model_catalog_available: true,
  });
  assert.equal(bridge.getModelInfo().model, 'example');
  assert.equal(bridge.getModelInfo().catalogAvailable, true);

  bridge.handleBackendResponse({
    model: '',
    provider: '',
    models: [],
    model_catalog_available: false,
  });
  assert.equal(bridge.getModelInfo().model, '');
  assert.deepEqual(bridge.getModelInfo().models, []);
  assert.equal(bridge.getModelInfo().catalogAvailable, false);
});

test('sending during a disconnect ends the placeholder with an explanation', async t => {
  const bridge = await loadBridge('disconnect');
  t.after(() => bridge.stopPolling());
  const messages = [];
  bridge.onMessage(message => messages.push(message));

  bridge.sendMessage('hi', '', '');

  assert.equal(messages[0].content, 'hi');
  assert.equal(messages[1].isStreaming, true);
  assert.equal(messages[2].id, messages[1].id);
  assert.equal(messages[2].isStreaming, false);
  assert.match(messages[2].content, /disconnected/);
});
