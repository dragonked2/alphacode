import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});

// bridge.ts imports the steer reconciliation from utils/steerQueue; a
// data: URL cannot resolve a relative specifier, so inline that module
// (itself import-free) as a data URL in the transpiled bridge source.
const steerSource = await readFile(new URL('../src/utils/steerQueue.ts', import.meta.url), 'utf8');
const { outputText: steerOutputText } = ts.transpileModule(steerSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const steerModuleUrl =
  'data:text/javascript;base64,' + Buffer.from(steerOutputText).toString('base64');
const bridgeOutputText = outputText.replace(
  "from '../utils/steerQueue'",
  `from '${steerModuleUrl}'`,
);

// bridge.ts also imports image comparison from utils/imageSource; inline
// it the same way so the data: URL module graph resolves.
const imageSource = await readFile(new URL('../src/utils/imageSource.ts', import.meta.url), 'utf8');
const { outputText: imageSourceText } = ts.transpileModule(imageSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const imageSourceModuleUrl =
  'data:text/javascript;base64,' + Buffer.from(imageSourceText).toString('base64');
const modelPreferenceSource = await readFile(new URL('../src/utils/modelPreference.ts', import.meta.url), 'utf8');
const { outputText: modelPreferenceText } = ts.transpileModule(modelPreferenceSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const snapshotDeltaSource = await readFile(new URL('../src/utils/snapshotDelta.ts', import.meta.url), 'utf8');
const { outputText: snapshotDeltaText } = ts.transpileModule(snapshotDeltaSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const bridgeWithImageSource = bridgeOutputText
  .replace("from '../utils/imageSource'", `from '${imageSourceModuleUrl}'`)
  .replace(
    "from '../utils/modelPreference'",
    `from 'data:text/javascript;base64,${Buffer.from(modelPreferenceText).toString('base64')}'`,
  )
  .replace(
    "from '../utils/snapshotDelta'",
    `from 'data:text/javascript;base64,${Buffer.from(snapshotDeltaText).toString('base64')}'`,
  );

test('backend request backpressure rejects before sending more work', async () => {
  const bridge = await loadBridge('request-backpressure');
  let sent = 0;
  bridge.ws = { readyState: WebSocket.OPEN, send() { sent++; } };
  for (let index = 0; index < 256; index++) bridge.pendingRequests.set(String(index), {});
  await assert.rejects(bridge.request({ action: 'files' }), /Too many pending/);
  assert.equal(sent, 0);
  assert.equal(bridge.pendingRequests.size, 256);
});

test('Stop retains bounded request capacity during overload', async t => {
  const bridge = await loadBridge('cancel-capacity');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  for (let index = 0; index < 256; index++) bridge.pendingRequests.set(String(index), {});
  const cancelled = bridge.request({ action: 'cancel', session_id: 'session' });
  assert.equal(sent[0].action, 'cancel');
  bridge.handleBackendResponse({ request_id: sent[0].request_id, ok: true });
  await cancelled;
  for (let index = 256; index < 264; index++) bridge.pendingRequests.set(String(index), {});
  await assert.rejects(bridge.request({ action: 'cancel' }), /Too many pending/);
});

test('stream deduplication preserves changed text of the same length', async t => {
  const bridge = await loadBridge('stream-text-identity');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('hello', '', 'Auto');
  const snapshot = {
    action: 'live_status', owned_session_id: 'local-session',
    client_prompt_id: sent[0].request_id, owned_busy: true,
  };
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 1, live_reply: 'A' });
  const count = messages.length;
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 2, live_reply: 'A' });
  assert.equal(messages.length, count);
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 3, live_reply: 'B' });
  assert.equal(messages.length, count + 1);
  assert.equal(messages.at(-1).content, 'B');
});

test('each live reply block becomes its own message bubble', async t => {
  const bridge = await loadBridge('live-reply-segments');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('check the files', '', 'Auto');
  const base = {
    action: 'live_status', owned_session_id: 'local-session',
    client_prompt_id: sent[0].request_id, owned_busy: true,
  };
  bridge.handleBackendResponse({
    ...base, owned_snapshot_seq: 1, live_replies: ['Checking the files.'], live_reply: 'Checking the files.',
  });
  const firstId = messages.at(-1).id;
  assert.equal(messages.at(-1).content, 'Checking the files.');
  bridge.handleBackendResponse({
    ...base, owned_snapshot_seq: 2,
    live_replies: ['Checking the files.', 'All fixed.'], live_reply: 'Checking the files.\n\nAll fixed.',
  });
  const completed = [...messages].reverse().find(message => message.id === firstId);
  assert.equal(completed.isStreaming, false);
  assert.equal(completed.content, 'Checking the files.');
  const second = messages.at(-1);
  assert.notEqual(second.id, firstId);
  assert.equal(second.content, 'All fixed.');
  assert.equal(second.isStreaming, true);
  bridge.handleBackendResponse({
    ...base, owned_snapshot_seq: 3, owned_busy: false,
    live_replies: ['Checking the files.', 'All fixed.'], live_reply: 'Checking the files.\n\nAll fixed.',
  });
  assert.equal(messages.at(-1).id, second.id);
  assert.equal(messages.at(-1).isStreaming, false);
  assert.equal(messages.at(-1).content, 'All fixed.');
});

test('turn-wide thinking is cleared from a reply when a tool starts another reply block', async t => {
  const bridge = await loadBridge('thinking-reply-segments');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('inspect and fix', '', 'Auto');
  const base = {
    action: 'live_status', owned_session_id: 'local-session',
    client_prompt_id: sent[0].request_id, owned_busy: true,
  };
  bridge.handleBackendResponse({
    ...base, owned_snapshot_seq: 1,
    live_replies: ['Checking the archive.'], live_reply: 'Checking the archive.',
    live_thinking: { text: 'I will inspect the archive.', active: true },
  });
  const firstId = messages.at(-1).id;
  assert.equal(messages.at(-1).thinking, 'I will inspect the archive.');

  bridge.handleBackendResponse({
    ...base, owned_snapshot_seq: 2,
    live_replies: ['Checking the archive.', 'The build is clean.'],
    live_reply: 'Checking the archive.\n\nThe build is clean.',
    live_thinking: { text: 'I will run the test suite.', active: true },
  });
  const retired = [...messages].reverse().find(message => message.id === firstId);
  assert.equal(retired.isStreaming, false);
  assert.equal(retired.thinking, '');
  assert.equal(messages.at(-1).thinking, 'I will run the test suite.');
});

async function loadBridge(testName) {
  const url = 'data:text/javascript;base64,' + Buffer.from(bridgeWithImageSource).toString('base64');
  return (await import(url + '#' + testName)).bridge;
}

test('changed images with equal lengths and suffixes still publish during streaming', async t => {
  const bridge = await loadBridge('image-suffix-collision');
  t.after(() => bridge.stopPolling());
  bridge.activeSessionId = 'images';
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  const publish = data => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'images', owned_busy: true,
    live_reply: 'Image', side_pane_images: [{ data, media_type: 'image/png' }],
  });
  const a = 'AAAA' + 'C'.repeat(64);
  const b = 'BBBB' + 'C'.repeat(64);
  publish(a);
  assert.equal(messages.length, 1);
  publish(a);
  assert.equal(messages.length, 1, 'unchanged images must not republish');
  publish(b);
  assert.equal(messages.length, 2, 'the changed image must reach the transcript');
  assert.equal(messages.at(-1).images[0], `data:image/png;base64,${b}`);
});

test('a prompt send failure ends its placeholder without replaying the action', async t => {
  const bridge = await loadBridge('prompt-send-race');
  t.after(() => bridge.stopPolling());
  let attempts = 0;
  bridge.ws = { readyState: WebSocket.OPEN, send() { attempts++; throw new Error('Send failed'); } };
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  assert.doesNotThrow(() => bridge.sendMessage('hello', '', 'Auto'));
  assert.equal(attempts, 1);
  assert.equal(bridge.isBusy, false);
  assert.equal(bridge.submittedPromptId, undefined);
  assert.equal(messages.at(-1).isStreaming, false);
  assert.match(messages.at(-1).content, /could not be sent/);
});

test('streaming reuses unchanged tools and still publishes same-length output changes', async t => {
  const bridge = await loadBridge('stable-tool-snapshots');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('hello', '', 'Auto');
  const tool = { id: 'read-1', name: 'read', args: { path: 'big.log' }, output: 'A'.repeat(100_000), status: 'done' };
  let seq = 0;
  const publish = (text, tools) => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'local-session', owned_busy: true,
    client_prompt_id: sent[0].request_id,
    owned_snapshot_seq: ++seq, live_reply: text, live_tools: tools,
  });
  publish('first', [tool]);
  const first = messages.at(-1).toolCalls;
  assert.equal(first?.length, 1);
  publish('second', [{ ...tool, args: { ...tool.args } }]);
  assert.equal(messages.at(-1).toolCalls, first, 'text-only streaming keeps tool identity');
  const count = messages.length;
  publish('second', [{ ...tool }]);
  assert.equal(messages.length, count, 'identical snapshots do not publish');
  publish('second', [{ ...tool, output: 'B'.repeat(100_000) }]);
  assert.equal(messages.length, count + 1, 'same-length result changes must publish');
  assert.notEqual(messages.at(-1).toolCalls, first);
  assert.equal(first[0].result, tool.output, 'published snapshots remain immutable');
  const changed = messages.at(-1).toolCalls;
  publish('third', [{ ...tool, output: changed[0].result }, { ...tool, id: 'read-2', status: 'running' }]);
  assert.equal(messages.at(-1).toolCalls[0], changed[0], 'unchanged cards survive another tool starting');
  publish('fourth', []);
  assert.equal(messages.at(-1).toolCalls, undefined, 'removing tools must publish');
  publish('fifth', [{ ...tool, status: 'running' }]);
  const running = messages.at(-1).toolCalls;
  publish('fifth', [{ ...tool, status: 'done' }]);
  assert.notEqual(messages.at(-1).toolCalls, running, 'status-only changes must publish');
  publish('fifth', [{ ...tool, args: { path: 'different.log' } }]);
  assert.equal(messages.at(-1).toolCalls[0].args.path, 'different.log', 'argument-only changes must publish');
  bridge.setActiveSessionId('another-chat');
  assert.equal(bridge.lastAssistantTools, undefined, 'tool snapshots must not retain another chat');
  assert.equal(bridge.lastAssistantText, '');
  assert.equal(bridge.lastAssistantThinking, undefined);
  assert.equal(bridge.lastAssistantImages, undefined);
});

test('a late owned status cannot replace newer history; explicit requests remain independent', async t => {
  const bridge = await loadBridge('late-transcript');
  t.after(() => bridge.stopPolling());
  const delivered = [];
  bridge.onTranscript(data => delivered.push(data));
  const common = { owned_session_id: 's', session_id: 's', owned_busy: true };
  bridge.handleBackendResponse({ ...common, action: 'live_status', owned_snapshot_seq: 5, live_reply: 'new' });
  const transcript = { message_count: 1, messages: [{ role: 'user', text: 'first' }] };
  bridge.handleBackendResponse({ ...common, action: 'status', owned_snapshot_seq: 4, transcript });
  assert.equal(delivered.length, 0);
  bridge.handleBackendResponse({ ...common, action: 'transcript', owned_snapshot_seq: 4, transcript });
  bridge.handleBackendResponse({ ...common, action: 'status', owned_snapshot_seq: 6, transcript });
  assert.equal(delivered.length, 2);
});

test('legacy tool rows are attached once for subscribers and the requesting caller', async t => {
  const bridge = await loadBridge('legacy-tool-reparse');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const delivered = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onTranscript(data => delivered.push(data));
  const response = bridge.fetchTranscript('s');
  const assistant = Object.freeze({
    role: 'assistant', text: 'done', tools: Object.freeze([{ name: 'first' }]),
  });
  bridge.handleBackendResponse({
    action: 'transcript', request_id: sent[0].request_id, ok: true, session_id: 's',
    transcript: { messages: [
      assistant, { role: 'tool', name: 'second', text: 'two' }, { role: 'tool', name: 'third', text: 'three' },
    ] },
  });
  const result = await response;
  assert.equal(delivered.length, 1);
  assert.deepEqual(result.messages[0].toolCalls.map(tool => tool.name), ['first', 'second', 'third']);
  assert.deepEqual(delivered[0].messages[0].toolCalls, result.messages[0].toolCalls);
  assert.equal(assistant.tools.length, 1);
});

test('a failed status send cannot wedge the polling loop', async t => {
  const bridge = await loadBridge('status-send-failure');
  const timers = [];
  t.mock.method(globalThis, 'setTimeout', callback => { timers.push(callback); return timers.length; });
  t.mock.method(globalThis, 'clearTimeout', () => {});
  t.mock.method(console, 'warn', () => {});
  t.after(() => bridge.stopPolling());
  bridge.ws = { readyState: WebSocket.OPEN, send() { throw new Error('Socket closed during send'); } };
  bridge.scheduleNextPoll();
  assert.doesNotThrow(() => timers.shift()());
  assert.equal(bridge.activeStatusRequest, undefined);
  assert.equal(timers.length, 1, 'a retry must remain scheduled');
  const sent = [];
  bridge.ws.send = wire => sent.push(JSON.parse(wire));
  timers.shift()();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].action, 'status');
});

test('file mention search matches Windows separators and caps results in source order', async () => {
  const bridge = await loadBridge('file-search');
  bridge.listWorkspaceEntries = async () => ({ files: ['src/One.rs', 'src\\Two.rs', 'other.rs'], folders: [], limited: false });
  assert.deepEqual(await bridge.fetchFiles('SRC\\', '/workspace'), ['src/One.rs', 'src\\Two.rs']);
  const files = Array.from({ length: 105 }, (_, index) => `src/${index}.rs`);
  Object.defineProperty(files, 100, { get() { throw new Error('scanned beyond the result limit'); } });
  bridge.listWorkspaceEntries = async () => ({ files, folders: [], limited: false });
  const matches = await bridge.fetchFiles('src/', '/workspace');
  assert.equal(matches.length, 100);
  assert.equal(matches[0], 'src/0.rs');
  assert.equal(matches[99], 'src/99.rs');
});

test('file mention searches reuse normalized paths within a snapshot', async () => {
  const bridge = await loadBridge('file-search-cache');
  const files = ['SRC/One.rs', 'SRC/Two.rs'];
  bridge.listWorkspaceEntries = async () => ({ files, folders: [], limited: false });
  assert.deepEqual(await bridge.fetchFiles('one', '/workspace'), ['SRC/One.rs']);
  const index = bridge.workspaceSearchPaths.get(files);
  assert.deepEqual(index, ['src/one.rs', 'src/two.rs']);
  assert.deepEqual(await bridge.fetchFiles('two', '/workspace'), ['SRC/Two.rs']);
  assert.equal(bridge.workspaceSearchPaths.get(files), index);
});

test('a stalled connection retries and ignores stale socket events', async t => {
  const bridge = await loadBridge('connect-deadline');
  const originalSocket = globalThis.WebSocket;
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    static CONNECTING = 0;
    readyState = 0;
    constructor(url) { this.url = url; sockets.push(this); }
    close() { this.readyState = 3; this.onclose?.(); }
  }
  globalThis.WebSocket = FakeSocket;
  t.after(() => { bridge.disconnect(); globalThis.WebSocket = originalSocket; });
  let deadline;
  t.mock.method(globalThis, 'setTimeout', (callback, delay) => {
    if (delay === 15000) deadline = callback;
    return 1;
  });
  t.mock.method(globalThis, 'clearTimeout', () => {});
  const retries = [];
  bridge.scheduleReconnect = url => retries.push(url);
  bridge.connect('ws://example.invalid/ws');
  deadline();
  assert.equal(bridge.getStatus(), 'disconnected');
  assert.equal(bridge.ws, null);
  assert.deepEqual(retries, ['ws://example.invalid/ws']);
  sockets[0].onopen();
  assert.equal(bridge.getStatus(), 'disconnected');
});

test('abandoned media previews skip request or decoding as appropriate', async () => {
  const bridge = await loadBridge('cancelled-preview');
  const alreadyCancelled = new AbortController();
  alreadyCancelled.abort();
  let requests = 0;
  bridge.request = async () => { requests++; throw new Error('should not request'); };
  await assert.rejects(bridge.previewMedia('image.png', '/workspace', alreadyCancelled.signal), { name: 'AbortError' });
  assert.equal(requests, 0);

  const cancelledDuringRequest = new AbortController();
  bridge.request = async () => {
    cancelledDuringRequest.abort();
    return { mime: 'image/png', data: 'invalid base64: must not decode' };
  };
  await assert.rejects(bridge.previewMedia('image.png', '/workspace', cancelledDuringRequest.signal), { name: 'AbortError' });
});

test('active media previews preserve bytes and MIME type', async () => {
  const bridge = await loadBridge('preview-bytes');
  bridge.request = async () => ({ mime: 'image/png', data: 'AAH/' });
  const blob = await bridge.previewMedia('image.png', '/workspace');
  assert.equal(blob.type, 'image/png');
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), new Uint8Array([0, 1, 255]));
});

test('a failed view subscriber does not interrupt later status or stream updates', async t => {
  const bridge = await loadBridge('subscriber-isolation');
  t.after(() => bridge.stopPolling());
  const errors = [];
  t.mock.method(console, 'error', (...args) => errors.push(args));
  const statuses = [];
  bridge.onStatus(() => { throw new Error('view failed'); });
  bridge.onStatus(status => statuses.push(status));
  bridge.setStatus('connected');
  bridge.setStatus('connected');
  bridge.setStatus('disconnected');
  assert.deepEqual(statuses, ['connected', 'disconnected']);

  const messages = [];
  bridge.onMessage(() => { throw new Error('message view failed'); });
  bridge.onMessage(message => messages.push(message));
  bridge.activeAssistantMsgId = 'turn-1';
  bridge.isBusy = true;
  bridge.failStreamingTurn('Connection interrupted');
  assert.equal(messages.length, 1);
  assert.equal(messages[0].isStreaming, false);
  assert.equal(bridge.isBusy, false);
  assert.equal(errors.length, 3);
});

test('reconnect backs off, caps delays, and cancels on explicit disconnect', async t => {
  const bridge = await loadBridge('reconnect-backoff');
  const delays = [];
  t.mock.method(globalThis, 'setTimeout', (_callback, delay) => {
    delays.push(delay);
    return 123;
  });
  const cleared = [];
  t.mock.method(globalThis, 'clearTimeout', timer => cleared.push(timer));
  for (let attempt = 0; attempt < 10; attempt++) {
    bridge.scheduleReconnect('ws://localhost/ws');
    bridge.scheduleReconnect('ws://localhost/ws');
    assert.equal(delays.length, attempt + 1, 'only one reconnect timer is queued');
    const base = Math.min(30000, 1000 * 2 ** Math.min(attempt, 5));
    assert.ok(delays[attempt] >= base && delays[attempt] < base * 1.2);
    bridge.reconnectTimer = null;
  }
  bridge.scheduleReconnect('ws://localhost/ws');
  bridge.disconnect();
  assert.deepEqual(cleared, [123]);
  assert.equal(bridge.reconnectTimer, null);
  assert.equal(bridge.reconnectAttempts, 0);
});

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
  assert.deepEqual(workflow[0].todos, []);
  workflow.length = 0;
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

test('live reasoning publishes while the slow status request is still pending', async t => {
  const bridge = await loadBridge('live-reasoning');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.pollStatus();
  bridge.sendMessage('Explain this project', '', 'Auto');

  assert.deepEqual(sent.map(request => request.action), ['status', 'prompt']);
  const sample = {
    owned_session_id: 'local-session',
    client_prompt_id: sent[1].request_id,
    live_reply: '',
    owned_busy: true,
  };
  bridge.handleBackendResponse({
    ...sample,
    client_prompt_id: 'previous-turn',
    action: 'live_status',
    owned_snapshot_seq: 1,
    live_thinking: { text: 'Stale', active: true },
  });
  assert.equal(messages.length, 2);

  bridge.handleBackendResponse({
    ...sample,
    action: 'live_status',
    owned_snapshot_seq: 3,
    live_thinking: { text: 'Reviewing the workspace', active: true },
  });
  const thinking = messages.at(-1);
  assert.equal(thinking.thinking, 'Reviewing the workspace');
  assert.equal(thinking.thinkingActive, true);
  assert.equal(thinking.isStreaming, true);
  assert.equal(thinking.content, '');

  bridge.handleBackendResponse({
    ...sample,
    action: 'status',
    request_id: sent[0].request_id,
    owned_snapshot_seq: 2,
    live_thinking: { text: 'Out of order', active: true },
  });
  assert.equal(messages.at(-1), thinking);

  bridge.handleBackendResponse({
    ...sample,
    action: 'live_status',
    owned_snapshot_seq: 4,
    live_thinking: { text: 'Reviewing the workspace', active: false },
    live_reply: 'The project starts here.',
  });
  const writing = messages.at(-1);
  assert.equal(writing.id, thinking.id);
  assert.equal(writing.thinkingActive, false);
  assert.equal(writing.isStreaming, true);

  bridge.handleBackendResponse({
    ...sample,
    action: 'live_status',
    owned_snapshot_seq: 5,
    owned_busy: false,
    live_thinking: { text: thinking.thinking, active: false },
    live_reply: 'The project starts here.',
  });
  assert.equal(messages.at(-1).id, thinking.id);
  assert.equal(messages.at(-1).isStreaming, false);
});

test('file listings share one request and late responses stay in their original workspace', async t => {
  const bridge = await loadBridge('workspace-files');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };

  const first = bridge.listWorkspaceEntries('workspace-a');
  assert.equal(bridge.listWorkspaceEntries('workspace-a'), first);
  const second = bridge.listWorkspaceEntries('workspace-b');
  assert.equal(sent.length, 2);
  bridge.handleBackendResponse({ request_id: sent[1].request_id, files: ['b.txt'], folders: ['empty'] });
  bridge.handleBackendResponse({ request_id: sent[0].request_id, files: ['a.txt'], limited: true });
  assert.deepEqual(await first, { files: ['a.txt'], folders: [], limited: true });
  assert.deepEqual(await second, { files: ['b.txt'], folders: ['empty'], limited: false });
  assert.deepEqual(await bridge.fetchFiles('', 'workspace-b'), ['b.txt']);
  assert.equal(sent.length, 2);
});

test('a rejected workspace leaves the active directory intact', async t => {
  const bridge = await loadBridge('workspace-error');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.setActiveWorkingDir('good-workspace');

  const invalid = bridge.selectWorkspace('missing-workspace');
  bridge.handleBackendResponse({ request_id: sent[0].request_id, ok: false, error: 'Missing directory' });
  await assert.rejects(invalid, /Missing directory/);
  assert.equal(bridge.getActiveWorkingDir(), 'good-workspace');

  const valid = bridge.selectWorkspace('other-workspace');
  bridge.handleBackendResponse({ request_id: sent[1].request_id, ok: true, working_dir: 'canonical-workspace' });
  assert.equal(await valid, 'canonical-workspace');
  assert.equal(bridge.getActiveWorkingDir(), 'canonical-workspace');
});

test('command replies carry a separate prompt ID and surface delivery failures', async () => {
  const bridge = await loadBridge('command-input');
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };

  const pending = bridge.sendInput('command-prompt-1', '');
  assert.equal(sent[0].action, 'input');
  assert.equal(sent[0].input_request_id, 'command-prompt-1');
  assert.equal(sent[0].prompt, '');
  assert.notEqual(sent[0].request_id, sent[0].input_request_id);
  bridge.handleBackendResponse({ request_id: sent[0].request_id, ok: false, error: 'The command no longer needs input' });
  await assert.rejects(pending, /no longer needs input/);
});

test('scheduler normalizes daemon state and rejects an invalid list', async t => {
  const bridge = await loadBridge('schedule-state');
  t.after(() => bridge.stopPolling());
  let request;
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => { request = JSON.parse(wire); } };

  const list = bridge.scheduleAction();
  const job = { id: 'job-1', task_description: 'Review notes', paused: true };
  bridge.handleBackendResponse({
    action: 'schedule',
    request_id: request.request_id,
    ok: true,
    state: { status: { Paused: { reason: 'manual' } }, total_cycles: 1 },
    items: [job, null, { task_description: 'Missing ID' }],
  });
  const result = await list;
  assert.equal(result.status, 'Paused');
  assert.deepEqual(result.items, [job]);

  const malformed = bridge.scheduleAction();
  bridge.handleBackendResponse({ action: 'schedule', request_id: request.request_id, ok: true });
  await assert.rejects(malformed, /invalid job list/);
});

test('model and effort switches publish only acknowledged changes in the selected chat', async t => {
  const bridge = await loadBridge('switch-settings');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  const route = { provider: 'Provider A', method: 'openai-oauth' };

  const change = bridge.switchModel('shared-model', '__companion__', route);
  assert.deepEqual(sent[0].value, ['Provider A', 'openai-oauth']);
  // The pick shows at once and is confirmed (or rolled back) when the backend answers.
  assert.equal(bridge.getModelInfo().model, 'shared-model');
  bridge.handleBackendResponse({
    action: 'model', request_id: sent[0].request_id, ok: true,
    selected_session_id: '__companion__', model: 'shared-model', provider: 'Provider A',
  });
  await change;
  assert.equal(bridge.getModelInfo().model, 'shared-model');
  assert.equal(bridge.getModelInfo().provider, 'Provider A');

  const effort = bridge.switchEffort('high');
  bridge.handleBackendResponse({
    action: 'effort', request_id: sent.at(-1).request_id, ok: true,
    selected_session_id: '__companion__', effort: 'high',
  });
  await effort;
  assert.equal(bridge.getModelInfo().effort, 'high');

  const rejected = bridge.switchModel('wrong-model');
  bridge.handleBackendResponse({
    action: 'model', request_id: sent.at(-1).request_id, ok: false, error: 'Route is unavailable',
  });
  await assert.rejects(rejected, /Route is unavailable/);
  assert.equal(bridge.getModelInfo().model, 'shared-model');

  const other = bridge.switchModel('other-model', 'other-chat');
  bridge.handleBackendResponse({
    action: 'model', request_id: sent.at(-1).request_id, ok: true,
    selected_session_id: 'other-chat', model: 'other-model',
  });
  await other;
  assert.equal(bridge.getModelInfo().model, 'shared-model');

  bridge.setActiveSessionId('other-chat');
  assert.equal(bridge.getModelInfo().model, '');
  assert.equal(bridge.getModelInfo().catalogAvailable, undefined);
});

test('provider sign-in surfaces an immediate rejection', async t => {
  const bridge = await loadBridge('provider-connect-rejected');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  const pending = bridge.providerConnect({ provider: 'test-provider', auth_method: 'api_key' });
  assert.equal(sent[0].action, 'provider_connect');
  bridge.handleBackendResponse({
    action: 'provider_connect', request_id: sent[0].request_id,
    ok: false, error: 'Enter an API key',
  });
  await assert.rejects(pending, /Enter an API key/);
});

test('desktop prompts carry image attachments separately from message text', async t => {
  const bridge = await loadBridge('image-attachments');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  const images = [['image/png', 'aW1hZ2U=']];

  const message = bridge.sendMessage('Review the screenshot.', 'vision-model', 'High', images);

  assert.equal(message.content, 'Review the screenshot.');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].action, 'prompt');
  assert.equal(sent[0].model, 'vision-model');
  assert.equal(sent[0].effort, 'high');
  assert.equal(sent[0].prompt, message.content);
  assert.deepEqual(sent[0].images, images);
});

test('model choices arrive before session discovery and reject a stale status request', async t => {
  const bridge = await loadBridge('early-models');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.pollStatus();
  const id = sent[0].request_id;
  bridge.handleBackendResponse({
    action: 'model_catalog', status_request_id: id, selected_session_id: '__companion__',
    model: 'ready-model', models: ['ready-model'], model_catalog_available: true,
  });
  assert.equal(bridge.getModelInfo().model, 'ready-model');
  bridge.handleBackendResponse({ action: 'status', request_id: id, ok: true });
  bridge.pollStatus();
  bridge.handleBackendResponse({
    action: 'model_catalog', status_request_id: id, selected_session_id: '__companion__', model: 'stale',
  });
  assert.equal(bridge.getModelInfo().model, 'ready-model');
});

test('workspace media requests carry workspace context and decode a typed blob', async t => {
  const bridge = await loadBridge('workspace-media');
  t.after(() => bridge.stopPolling());
  let wire;
  bridge.ws = { readyState: WebSocket.OPEN, send: payload => { wire = JSON.parse(payload); } };
  const result = bridge.previewMedia('docs\\sample.pdf', 'C:/workspace');
  assert.equal(wire.path, 'docs/sample.pdf');
  assert.equal(wire.working_dir, 'C:/workspace');
  bridge.handleBackendResponse({
    request_id: wire.request_id, ok: true, mime: 'application/pdf', data: 'JVBERi0=',
  });
  const blob = await result;
  assert.equal(blob.type, 'application/pdf');
  assert.equal(await blob.text(), '%PDF-');
});

 test('a catalog arriving after its fast status response still confirms the model', async t => {
  const bridge = await loadBridge('late-catalog');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.pollStatus();
  const id = sent[0].request_id;
  bridge.handleBackendResponse({ action: 'status', request_id: id, ok: true, selected_session_id: '__companion__' });
  bridge.handleBackendResponse({ action: 'model_catalog', status_request_id: id, selected_session_id: '__companion__', model: 'ready', provider: 'free', models: ['ready'], model_catalog_available: true });
  assert.equal(bridge.getModelInfo().model, 'ready');
});

test('workflow shows observed tool activity even without a saved todo plan', async t => {
  const bridge = await loadBridge('workflow-live-activity');
  t.after(() => bridge.stopPolling());
  const states = [];
  bridge.onWorkflow(state => states.push(state));
  bridge.setWorkflowRequested(true);
  bridge.handleBackendResponse({ action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 1, owned_busy: true,
    live_tools: [{ id: 'write-one', name: 'write', status: 'running' }] });
  assert.deepEqual(states.at(-1).activity, [{ id: 'write-one', name: 'write', status: 'running' }]);
  assert.deepEqual(states.at(-1).todos, []);
  bridge.handleBackendResponse({ action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 2, owned_busy: false,
    live_tools: [{ id: 'write-one', name: 'write', status: 'completed' }] });
  assert.equal(states.at(-1).activity[0].status, 'completed');
});

test('configured free chat can queue its first prompt before catalog discovery', async t => {
  const bridge = await loadBridge('instant-free-chat');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.handleBackendResponse({ action: 'subscribe', model: 'AlphaCloud', provider: 'alphacloud', subscribed: true });
  assert.equal(bridge.getModelInfo().model, 'AlphaCloud');
  assert.equal(bridge.getModelInfo().catalogAvailable, undefined);
  bridge.sendMessage('Write a Python script.', '', '');
  assert.equal(sent[0].action, 'prompt');
  assert.equal(sent[0].prompt, 'Write a Python script.');
});

test('live status re-anchors turn timing to the server turn start after navigation', async t => {
  const bridge = await loadBridge('turn-timing-reanchor');
  t.after(() => bridge.stopPolling());
  const startedAt = 1_700_000_000_000;
  bridge.handleBackendResponse({ action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 1,
    owned_busy: true, turn_started_epoch_ms: startedAt, queued_steers: [], injected_steers: [] });
  assert.equal(bridge.getTurnTiming().startedAt, startedAt);
  // Switching chats resets the readout (resumeChat / setActiveSessionId);
  // the still-running turn's next live snapshot must restore the real
  // start instead of leaving the composer to anchor at re-observation.
  bridge.resetTurnTiming();
  assert.equal(bridge.getTurnTiming().startedAt, null);
  bridge.handleBackendResponse({ action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 2,
    owned_busy: true, turn_started_epoch_ms: startedAt, queued_steers: [], injected_steers: [] });
  assert.equal(bridge.getTurnTiming().startedAt, startedAt);
});

test('queued steers live in the transcript: queued, then delivered, then not sent', async t => {
  const bridge = await loadBridge('steer-transcript-lifecycle');
  t.after(() => bridge.stopPolling());
  const userMessages = [];
  bridge.onMessage(message => { if (message.role === 'user') userMessages.push(message); });
  const live = (seq, queued_steers, injected_steers) => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: seq,
    owned_busy: true, queued_steers, injected_steers,
  });

  live(1, ['redirect the work'], []);
  assert.equal(userMessages.length, 1);
  assert.equal(userMessages[0].content, 'redirect the work');
  assert.equal(userMessages[0].delivery, 'queued');
  assert.equal(userMessages[0].sessionId, 'owned');
  const steerId = userMessages[0].id;

  // The model receives it: the same entry transitions, no duplicate.
  live(2, [], ['redirect the work']);
  assert.equal(userMessages.length, 2);
  assert.equal(userMessages[1].id, steerId);
  assert.equal(userMessages[1].delivery, undefined);

  // A second steer that is cleared before injection is marked not sent.
  live(3, ['second steer'], ['redirect the work']);
  assert.equal(userMessages.length, 3);
  assert.equal(userMessages[2].delivery, 'queued');
  const secondId = userMessages[2].id;
  live(4, [], ['redirect the work']);
  assert.equal(userMessages.length, 4);
  assert.equal(userMessages[3].id, secondId);
  assert.equal(userMessages[3].delivery, 'discarded');
});

test('app wires transcript merges and delivery-aware message updates', async () => {
  const appSource = await readFile(new URL('../src/App.tsx', import.meta.url), 'utf8');
  assert.match(appSource, /mergeTranscriptMessages\(c\.messages, t\)/);
  assert.match(appSource, /existing\.delivery === msg\.delivery/);
});

test('a tool row from the transcript joins its assistant turn instead of becoming a user message', async t => {
  const bridge = await loadBridge('tool-rows');
  t.after(() => bridge.stopPolling());
  const payload = bridge.parseTranscriptPayload({
    session_id: 's1',
    transcript: {
      message_count: 3,
      messages: [
        { role: 'user', text: 'make a page' },
        { role: 'assistant', text: 'Creating it.', tools: [{ name: 'write' }] },
        { role: 'tool', text: 'Created index.html (3 lines)', tool_data: null },
      ],
    },
  });
  assert.deepEqual(payload.messages.map(m => m.role), ['user', 'assistant']);
  const calls = payload.messages[1].toolCalls;
  assert.equal(calls.length, 2);
  assert.equal(calls.at(-1).result, 'Created index.html (3 lines)');
  assert.ok(!payload.messages.some(m => m.role === 'user' && m.content.includes('Created index.html')));
});

test('cancelling a preview retires its pending request and ignores a late reply', async () => {
  // Unique cache key: 'cancelled-preview' is already used above, and that
  // test replaces bridge.request on the shared singleton.
  const bridge = await loadBridge('cancelled-preview-late-reply');
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  const controller = new AbortController();
  const pending = bridge.previewMedia('image.png', 'project', controller.signal);
  controller.abort();
  await assert.rejects(pending, { name: 'AbortError' });
  assert.equal(bridge.pendingRequests.size, 0);
  let broadcasts = 0;
  bridge.applyBroadcastFields = () => { broadcasts++; };
  bridge.handleBackendResponse({ request_id: sent[0].request_id, ok: true });
  assert.equal(broadcasts, 0);
});

test('legacy transcript rows are folded once without mutating the backend snapshot', async () => {
  const bridge = await loadBridge('legacy-fold');
  const data = {
    session_id: 'past',
    transcript: { messages: [
      { role: 'assistant', text: 'hello' },
      { role: 'tool', content: 'one' },
      { role: 'tool', content: 'two' },
    ] },
  };
  for (let i = 0; i < 2; i++) {
    const parsed = bridge.parseTranscriptPayload(data);
    assert.deepEqual(parsed.messages[0].toolCalls.map(tool => tool.result), ['one', 'two']);
  }
  assert.equal(data.transcript.messages[0].tools, undefined);
});

test('matching reconnect replaces the warning and keeps partial text without resending', async t => {
  const bridge = await loadBridge('interrupt-same-turn');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('summarize', '', 'Auto');
  const snapshot = {
    action: 'live_status', owned_session_id: 'local-session',
    client_prompt_id: sent[0].request_id, owned_busy: true,
  };
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 1, live_reply: 'partial' });
  const id = messages.at(-1).id;
  bridge.interruptStreamingTurn();
  assert.match(messages.at(-1).content, /partial[\s\S]*interrupted/i);
  bridge.submittedPromptId = undefined;
  bridge.lastOwnedSnapshot = 0;
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 1 });
  assert.equal(messages.at(-1).id, id);
  assert.equal(messages.at(-1).content, 'partial');
  assert.equal(messages.at(-1).isStreaming, true);
  bridge.handleBackendResponse({ ...snapshot, owned_snapshot_seq: 2, owned_busy: false, live_reply: 'finished' });
  assert.equal(messages.at(-1).id, id);
  assert.equal(messages.at(-1).content, 'finished');
  assert.equal(sent.filter(request => request.action === 'prompt').length, 1);
});

test('new prompt failures never borrow the preceding answer', async t => {
  const bridge = await loadBridge('new-prompt-failure');
  t.after(() => bridge.stopPolling());
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  bridge.lastAssistantText = 'previous answer';
  bridge.lastAssistantThinking = 'previous reasoning';
  bridge.ws = null;
  bridge.sendMessage('new question', '', 'Auto');
  assert.doesNotMatch(messages.at(-1).content, /previous answer/);
  assert.equal(bridge.lastAssistantThinking, undefined);
  assert.match(messages.at(-1).content, /disconnected/);
});

test('a different server prompt cannot replace interrupted text', async t => {
  const bridge = await loadBridge('interrupt-new-turn');
  t.after(() => bridge.stopPolling());
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  bridge.activeSessionId = 'chat';
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'chat', client_prompt_id: 'a',
    owned_snapshot_seq: 1, owned_busy: true, live_reply: 'partial',
  });
  bridge.interruptStreamingTurn();
  const interrupted = messages.at(-1);
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'chat', client_prompt_id: 'b',
    owned_snapshot_seq: 2, owned_busy: false, live_reply: 'other reply',
  });
  assert.notEqual(messages.at(-1).id, interrupted.id);
  assert.equal(messages.at(-1).content, 'other reply');
});

test('fast steer delivery keeps attachment order across session binding and releases the mirror', async t => {
  const bridge = await loadBridge('steer-fast-delivery');
  t.after(() => bridge.stopPolling());
  const messages = [];
  bridge.onMessage(message => { if (message.role === 'user') messages.push(message); });
  bridge.activeSessionId = '__companion__';
  bridge.request = async () => ({ ok: true });
  await bridge.queueSteer('same', [['image/png', 'YQ==']]);
  await bridge.queueSteer('same', [['image/png', 'Yg==']]);
  const live = (seq, queued_steers, injected_steers) => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: seq,
    owned_busy: true, queued_steers, injected_steers,
  });
  live(1, ['same'], ['same']);
  assert.equal(messages.length, 2);
  assert.equal(messages[0].sessionId, 'owned');
  assert.equal(messages[0].delivery, undefined);
  assert.deepEqual(messages[0].images, ['data:image/png;base64,YQ==']);
  assert.equal(messages[1].delivery, 'queued');
  assert.deepEqual(messages[1].images, ['data:image/png;base64,Yg==']);
  assert.equal(bridge.steerClaims.length, 0);
  assert.equal(bridge.steerMessages.size, 1);
  live(2, [], ['same', 'same']);
  live(3, [], ['same', 'same']);
  assert.equal(messages.length, 3);
  assert.equal(messages[2].id, messages[1].id);
  assert.equal(bridge.steerMessages.size, 0);
});

test('workflow reuses unchanged tasks across activity and resolves dependency transitions', async t => {
  const bridge = await loadBridge('workflow-task-identity');
  t.after(() => bridge.stopPolling());
  const states = [];
  bridge.onWorkflow(state => states.push(state));
  bridge.setWorkflowRequested(true);
  const tasks = [
    { id: 'a', content: 'Layout', status: 'pending' },
    { id: 'b', content: 'Review', status: 'pending', blocked_by: ['a'], priority: 'high' },
  ];
  const publish = detail => bridge.handleBackendResponse({
    workflow: { available: true, detail, todos: tasks },
  });
  publish('first');
  const first = states.at(-1);
  assert.equal(first.todos[1].waitingForId, 'a');
  assert.equal(first.todos[1].status, 'blocked');
  const before = states.length;
  tasks[0].confidence_history = [30, 70];
  publish('first');
  assert.equal(states.length, before);
  publish('other activity');
  assert.equal(states.at(-1).todos, first.todos);
  assert.equal(states.at(-1).plan, first.plan);
  tasks[0].status = 'completed';
  publish('other activity');
  assert.notEqual(states.at(-1).todos, first.todos);
  assert.equal(states.at(-1).todos[1].status, 'pending');
  assert.equal(states.at(-1).todos[1].waitingForId, undefined);
  tasks[1].blocked_by[0] = 'missing';
  publish('other activity');
  assert.equal(states.at(-1).todos[1].waitingFor, 'missing');
  assert.equal(states.at(-1).todos[1].status, 'blocked');
});

test('a late new-chat response cannot replace a later selection', async t => {
  const bridge = await loadBridge('new-chat-selection');
  t.after(() => bridge.stopPolling());
  let finish;
  bridge.request = () => new Promise(resolve => { finish = resolve; });
  const creating = bridge.newChat();
  bridge.setActiveSessionId('chosen');
  finish({ working_dir: 'old-folder' });
  assert.equal(await creating, null);
  assert.equal(bridge.getActiveSessionId(), 'chosen');
});

test('only a draft promotion transfers the placeholder identity', async t => {
  const bridge = await loadBridge('draft-identity');
  t.after(() => bridge.stopPolling());
  const events = [];
  bridge.onOwnedSessionId((id, promoted) => events.push([id, promoted]));
  bridge.setActiveSessionId('__companion__');
  bridge.updateOwnedSessionId('first');
  bridge.setActiveSessionId('saved');
  bridge.updateOwnedSessionId('saved');
  assert.deepEqual(events, [['first', true], ['saved', false]]);
});

test('context usage belongs to the selected session and only changes notify', async t => {
  const bridge = await loadBridge('context-ownership');
  t.after(() => bridge.stopPolling());
  bridge.setActiveSessionId('first');
  const updates = [];
  const off = bridge.onTokenMetrics(value => updates.push(value));
  const sample = { action: 'status', owned_session_id: 'first',
    token_metrics: { context_size: 250, context_max: 1000, context_source: 'estimated' } };
  bridge.applyBroadcastFields(sample);
  bridge.applyBroadcastFields(sample);
  assert.equal(updates.length, 2);
  assert.equal(bridge.getTokenMetrics().contextSource, 'estimated');
  bridge.setActiveSessionId('second');
  bridge.applyBroadcastFields(sample);
  assert.equal(bridge.getTokenMetrics().contextSource, 'unknown');
  assert.equal(bridge.getTokenMetrics().contextMax, null);
  off();
});

test('resumeChat syncs activeWorkingDir from the resumed chat workspace', async t => {
  const bridge = await loadBridge('resume-sync-workspace');
  t.after(() => bridge.stopPolling());
  const dirs = [];
  bridge.setActiveWorkingDir('/repo/a');
  const off = bridge.onWorkingDir(dir => dirs.push(dir));
  bridge.request = async payload => {
    if (payload.action === 'resume_chat') {
      return {
        ok: true,
        action: 'resume_chat',
        session_id: 'chat-b',
        resumed_live: true,
        working_dir: '/repo/b',
        transcript: { message_count: 1, messages: [{ role: 'user', text: 'hi' }] },
      };
    }
    return { ok: true };
  };
  const returnedDir = await bridge.resumeChat('chat-b');
  assert.equal(returnedDir, '/repo/b');
  assert.equal(bridge.getActiveWorkingDir(), '/repo/b');
  assert.equal(dirs.at(-1), '/repo/b');
  off();
});

test('live_status_detail surfaces retry progress on the streaming assistant message', async t => {
  const bridge = await loadBridge('live-retry-status');
  t.after(() => bridge.stopPolling());
  const sent = [];
  const messages = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.onMessage(message => messages.push(message));
  bridge.sendMessage('hello', '', 'Auto');
  const common = {
    action: 'live_status',
    owned_session_id: 'local-session',
    client_prompt_id: sent[0].request_id,
    owned_busy: true,
    live_reply: '',
  };
  bridge.handleBackendResponse({
    ...common,
    owned_snapshot_seq: 1,
    live_status_detail: 'Connection failed — retrying (2/4) in 2s…',
  });
  assert.equal(messages.at(-1).statusDetail, 'Connection failed — retrying (2/4) in 2s…');
  bridge.handleBackendResponse({
    ...common,
    owned_snapshot_seq: 2,
    live_status_detail: 'Connection failed — retrying (3/4) in 4s…',
  });
  assert.equal(messages.at(-1).statusDetail, 'Connection failed — retrying (3/4) in 4s…');
  bridge.handleBackendResponse({
    ...common,
    owned_snapshot_seq: 3,
    live_reply: 'Recovered answer',
    live_status_detail: null,
  });
  assert.equal(messages.at(-1).statusDetail, undefined);
  assert.equal(messages.at(-1).content, 'Recovered answer');
});

test('a live snapshot for another session cannot touch the visible chat', async t => {
  const bridge = await loadBridge('cross-session-snapshot');
  t.after(() => bridge.stopPolling());
  bridge.activeSessionId = 'chat-a';
  const messages = [];
  bridge.onMessage(message => messages.push(message));

  const live = (owned, seq, reply) => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: owned, owned_snapshot_seq: seq,
    owned_busy: true, live_reply: reply,
  });

  live('chat-a', 10, 'for A');
  assert.equal(messages.length, 1);
  assert.match(messages.at(-1).content, /for A/);

  // Same sequence space, different session: must be ignored entirely.
  live('chat-b', 11, 'for B');
  assert.equal(messages.length, 1, 'another session must not append to this transcript');
  assert.doesNotMatch(messages.at(-1).content, /for B/);

  // And it must not have advanced this session's watermark: the next
  // snapshot for A with a lower-than-11 sequence still applies.
  live('chat-a', 12, 'for A again');
  assert.equal(messages.length, 2);
  assert.match(messages.at(-1).content, /for A again/);
});

test('a snapshot with a replayed sequence number is dropped', async t => {
  const bridge = await loadBridge('duplicate-snapshot-seq');
  t.after(() => bridge.stopPolling());
  bridge.activeSessionId = '__companion__';
  const messages = [];
  bridge.onMessage(message => messages.push(message));
  const live = (seq, reply) => bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: seq,
    owned_busy: true, live_reply: reply,
  });
  live(5, 'first');
  const afterFirst = messages.length;
  live(5, 'first');
  assert.equal(messages.length, afterFirst, 'a duplicate sequence must not republish');
  live(4, 'older');
  assert.equal(messages.length, afterFirst, 'an older sequence must not republish');
});

test('delta live snapshots render like full ones and a gap requests full resync', async t => {
  const bridge = await loadBridge('snapshot-delta-live');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.activeSessionId = '__companion__';
  const messages = [];
  bridge.onMessage(message => messages.push(message));

  // First frame after negotiation is full; the next is a delta whose
  // patch only appends to the streamed reply.
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 1,
    owned_busy: true, live_reply: 'Hello',
    snapshot_delta: { v: 1, kind: 'full', seq: 1 },
  });
  bridge.handleBackendResponse({
    action: 'live_status', owned_snapshot_seq: 2,
    snapshot_delta: { v: 1, kind: 'delta', seq: 2, base_seq: 1 },
    patch: { $obj: { owned_snapshot_seq: { $set: 2 }, live_reply: { $append: ' world' } } },
  });
  assert.equal(messages.at(-1).content, 'Hello world');

  // A delta against a base we do not hold is dropped and triggers an
  // explicit full-snapshot status request.
  const beforeGap = messages.length;
  bridge.handleBackendResponse({
    action: 'live_status', owned_snapshot_seq: 4,
    snapshot_delta: { v: 1, kind: 'delta', seq: 4, base_seq: 3 },
    patch: { $obj: { owned_snapshot_seq: { $set: 4 }, live_reply: { $append: '?' } } },
  });
  assert.equal(messages.length, beforeGap, 'gap frame must not render');
  const resync = sent.at(-1);
  assert.equal(resync.action, 'status');
  assert.equal(resync.snapshot_full, true);
  assert.equal(resync.snapshot_delta_version, 1);
});

test('delta fallback on reconnect: stale base dropped, full resync, chain resumes', async t => {
  const bridge = await loadBridge('snapshot-delta-reconnect');
  t.after(() => bridge.stopPolling());
  const sent = [];
  bridge.ws = { readyState: WebSocket.OPEN, send: wire => sent.push(JSON.parse(wire)) };
  bridge.activeSessionId = '__companion__';
  const messages = [];
  bridge.onMessage(message => messages.push(message));

  // Pre-reconnect: full + delta chain renders.
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 1,
    owned_busy: true, live_reply: 'Before',
    snapshot_delta: { v: 1, kind: 'full', seq: 1 },
  });
  assert.equal(messages.at(-1).content, 'Before');

  // Reconnect: onopen resets the decoder and renegotiates on subscribe
  // (asserted in source below); a delta chained to the pre-reconnect
  // base must not render and must request an explicit full snapshot.
  bridge.snapshotDecoder.reset();
  const beforeStale = messages.length;
  bridge.handleBackendResponse({
    action: 'live_status', owned_snapshot_seq: 2,
    snapshot_delta: { v: 1, kind: 'delta', seq: 2, base_seq: 1 },
    patch: { $obj: { owned_snapshot_seq: { $set: 2 }, live_reply: { $append: ' stale' } } },
  });
  assert.equal(messages.length, beforeStale, 'stale-base delta after reconnect must not render');
  assert.equal(sent.at(-1).action, 'status');
  assert.equal(sent.at(-1).snapshot_full, true);

  // The full resync re-bases; deltas chain from it again.
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 3,
    owned_busy: true, live_reply: 'After',
    snapshot_delta: { v: 1, kind: 'full', seq: 3 },
  });
  bridge.handleBackendResponse({
    action: 'live_status', owned_snapshot_seq: 4,
    snapshot_delta: { v: 1, kind: 'delta', seq: 4, base_seq: 3 },
    patch: { $obj: { owned_snapshot_seq: { $set: 4 }, live_reply: { $append: ' reconnect' } } },
  });
  assert.equal(messages.at(-1).content, 'After reconnect');

  // Legacy full snapshot (bridge without delta support) still renders.
  bridge.handleBackendResponse({
    action: 'live_status', owned_session_id: 'owned', owned_snapshot_seq: 5,
    owned_busy: false, live_reply: 'Legacy full',
  });
  assert.equal(messages.at(-1).content, 'Legacy full');
});

test('reconnect renegotiates delta and resets decoder in source', async () => {
  assert.ok(source.includes('this.snapshotDecoder.reset()'), 'onopen resets delta bases');
  assert.ok(source.includes('snapshot_delta_versions: [...SNAPSHOT_DELTA_VERSIONS]'), 'subscribe renegotiates');
});
