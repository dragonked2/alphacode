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

test('workflow polling is opt-in and repeated snapshots emit once', async t => {
  const bridge = await loadBridge('workflow');
  t.after(() => bridge.stopPolling());
  const workflow = [];
  const requests = [];
  bridge.onWorkflow(state => workflow.push(state));
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => requests.push(JSON.parse(wire)),
  };

  bridge.pollStatus();
  assert.equal(requests[0].include_workflow, false);
  const snapshot = {
    workflow: {
      available: true,
      intention: '',
      swarm: [{ session_id: 'worker-1', status: 'running' }],
      swarm_plan: { items: [{ content: 'Check formatting', status: 'ready' }] },
    },
  };
  bridge.handleBackendResponse({ ...snapshot, request_id: requests[0].request_id });
  assert.equal(workflow.length, 0);

  bridge.setWorkflowRequested(true);
  assert.equal(requests[1].include_workflow, true);
  bridge.handleBackendResponse({ ...snapshot, request_id: requests[1].request_id });
  bridge.handleBackendResponse(snapshot);
  assert.equal(workflow.length, 2);
  assert.equal(workflow[1].agents[0].status, 'working');
  assert.equal(workflow[1].plan, '• Check formatting (ready)');

  bridge.setActiveSessionId('another-chat');
  assert.deepEqual(workflow[2].agents, []);
});

test('identical status snapshots avoid republishing chat and model state', async t => {
  const bridge = await loadBridge('deduplicate-status');
  t.after(() => bridge.stopPolling());
  const sessions = [];
  const models = [];
  bridge.onSessions(state => sessions.push(state));
  bridge.onModelInfo(state => models.push(state));
  const status = { sessions: [{ id: 'chat-1', title: 'Demo' }], model: 'local', models: ['local'] };
  bridge.handleBackendResponse(status);
  const sessionCount = sessions.length;
  const modelCount = models.length;
  bridge.handleBackendResponse(status);
  assert.equal(sessions.length, sessionCount);
  assert.equal(models.length, modelCount);
  bridge.handleBackendResponse({ ...status, sessions: [{ id: 'chat-1', title: 'Renamed' }] });
  assert.equal(sessions.length, sessionCount + 1);
});

test('a late workflow response cannot overwrite the current subscription', async t => {
  const bridge = await loadBridge('workflow-race');
  t.after(() => bridge.stopPolling());
  const requests = [];
  const workflow = [];
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => requests.push(JSON.parse(wire)),
  };
  bridge.onWorkflow(state => workflow.push(state));

  bridge.setWorkflowRequested(true);
  const stale = requests[0].request_id;
  bridge.setWorkflowRequested(false);
  bridge.setWorkflowRequested(true);
  bridge.handleBackendResponse({
    action: 'status',
    request_id: stale,
    workflow: { swarm: [{ session_id: 'old-worker', status: 'running' }] },
  });

  assert.deepEqual(workflow.at(-1).agents, []);
  assert.equal(requests.length, 2);
  bridge.handleBackendResponse({
    action: 'status',
    request_id: requests[1].request_id,
    workflow: { swarm: [{ session_id: 'new-worker', status: 'running' }] },
  });
  assert.equal(workflow.at(-1).agents[0].id, 'new-worker');
});

test('concurrent provider and account loads each send one request', async t => {
  const bridge = await loadBridge('settings-requests');
  t.after(() => bridge.stopPolling());
  const requests = [];
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => requests.push(JSON.parse(wire)),
  };

  const providers = bridge.fetchProviders();
  assert.equal(bridge.fetchProviders(), providers);
  const accounts = bridge.listAccounts();
  assert.equal(bridge.listAccounts(), accounts);

  assert.deepEqual(requests.map(request => request.action), ['providers', 'account_list']);
  bridge.handleBackendResponse({ request_id: requests[0].request_id, providers: [] });
  bridge.handleBackendResponse({ request_id: requests[1].request_id, accounts: [] });
  assert.equal(await providers, true);
  assert.deepEqual((await accounts).accounts, []);
});

test('transcript errors reach the chat instead of looking like empty history', async t => {
  const bridge = await loadBridge('transcript-error');
  t.after(() => bridge.stopPolling());
  const requests = [];
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => requests.push(JSON.parse(wire)),
  };
  const transcript = bridge.fetchTranscript('saved-chat');
  bridge.handleBackendResponse({
    request_id: requests[0].request_id,
    ok: false,
    error: 'Session storage unavailable',
  });
  await assert.rejects(transcript, /Session storage unavailable/);
});

test('a status timeout removes the cached running worker until a fresh update', async t => {
  const bridge = await loadBridge('workflow-timeout');
  t.after(() => bridge.stopPolling());
  const requests = [];
  const workflow = [];
  bridge.ws = {
    readyState: WebSocket.OPEN,
    send: wire => requests.push(JSON.parse(wire)),
  };
  bridge.onWorkflow(state => workflow.push(state));
  bridge.setWorkflowRequested(true);
  bridge.handleBackendResponse({
    action: 'status',
    request_id: requests[0].request_id,
    workflow: { swarm: [{ session_id: 'worker-1', status: 'running' }] },
  });
  assert.equal(workflow.at(-1).agents[0].status, 'working');

  bridge.pollStatus();
  bridge.activeStatusRequest.deadline = 0;
  bridge.pollStatus();
  assert.equal(requests.length, 3);
  assert.equal(workflow.at(-1).available, false);
  assert.deepEqual(workflow.at(-1).agents, []);
  assert.match(workflow.at(-1).detail, /timed out/);
});
