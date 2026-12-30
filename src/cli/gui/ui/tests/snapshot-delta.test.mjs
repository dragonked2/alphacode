import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/snapshotDelta.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const {
  SNAPSHOT_DELTA_VERSIONS,
  SnapshotDeltaDecoder,
  applySnapshotPatch,
  diffSnapshot,
  negotiateSnapshotDeltaVersion,
} = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

const liveSnapshot = seq => ({
  action: 'live_status',
  owned_snapshot_seq: seq,
  owned_busy: true,
  owned_error: null,
  live_replies: ['Checking the files.'],
  live_tools: [
    { id: 't1', name: 'read', output: 'done', status: 'done' },
    { id: 't2', name: 'shell', output: 'partial', status: 'running' },
  ],
  queued_steers: ['also check tests'],
  live_thinking: { text: 'hmm', active: true },
});

function assertRoundTrip(base, next) {
  const patch = diffSnapshot(base, next);
  assert.ok(patch, 'snapshots differ');
  assert.deepEqual(applySnapshotPatch(base, patch), next, 'apply(delta) equals full');
  return patch;
}

test('apply(delta) equals full for representative mutations', () => {
  const base = liveSnapshot(1);

  // Message append: new reply segment and new tool.
  const appended = liveSnapshot(2);
  appended.live_replies = ['Checking the files.', 'All fixed.'];
  appended.live_tools = [...appended.live_tools,
    { id: 't3', name: 'edit', output: '', status: 'running' }];
  assertRoundTrip(base, appended);

  // Message edit: streamed text/tool output grow by appending; the
  // unchanged prefix is not resent.
  const edited = liveSnapshot(2);
  edited.live_replies = ['Checking the files. Found it.'];
  edited.live_tools = [edited.live_tools[0],
    { ...edited.live_tools[1], output: 'partial output, more' }];
  edited.live_thinking = { text: 'hmm, interesting', active: true };
  const patch = assertRoundTrip(base, edited);
  assert.ok(JSON.stringify(patch).includes('$append'));
  assert.ok(!JSON.stringify(patch).includes('Checking the files.'));

  // Field changes and nested removal.
  const fields = liveSnapshot(2);
  fields.owned_busy = false;
  fields.owned_error = 'boom';
  fields.live_thinking = { text: 'hmm' };
  assertRoundTrip(base, fields);

  // Removals: steer consumed, tool list shrinks, key disappears.
  const withReply = { ...liveSnapshot(1), live_reply: 'Checking the files.' };
  const removed = liveSnapshot(2);
  removed.queued_steers = [];
  removed.live_tools = [removed.live_tools[0]];
  assertRoundTrip(withReply, removed);

  // Type changes.
  const typed = liveSnapshot(2);
  typed.live_thinking = null;
  typed.queued_steers = 'none';
  assertRoundTrip(base, typed);

  assert.equal(diffSnapshot(base, structuredClone(base)), null);
  // Applying a patch never mutates the base.
  const frozen = structuredClone(base);
  assertRoundTrip(base, appended);
  assert.deepEqual(base, frozen);
});

test('version negotiation picks the highest common version', () => {
  assert.deepEqual([...SNAPSHOT_DELTA_VERSIONS], [1]);
  assert.equal(negotiateSnapshotDeltaVersion([1], [1]), 1);
  assert.equal(negotiateSnapshotDeltaVersion([2, 1], [1]), 1);
  assert.equal(negotiateSnapshotDeltaVersion([1], [2, 1]), 1);
  assert.equal(negotiateSnapshotDeltaVersion([2], [1]), null);
  assert.equal(negotiateSnapshotDeltaVersion([], [1]), null);
});

test('decoder: full, delta chain, gap, version mismatch, legacy', () => {
  const decoder = new SnapshotDeltaDecoder();
  const first = liveSnapshot(10);

  // Delta before any full frame is a gap: resync, nothing applied.
  assert.deepEqual(decoder.decode({
    action: 'live_status', owned_snapshot_seq: 10,
    snapshot_delta: { v: 1, kind: 'delta', seq: 10, base_seq: 9 },
    patch: { $obj: {} },
  }), { kind: 'resync', reason: 'gap' });

  // First connect: full frame, envelope stripped.
  const full = decoder.decode({
    ...first, snapshot_delta: { v: 1, kind: 'full', seq: 10 },
  });
  assert.deepEqual(full, { kind: 'snapshot', snapshot: first });
  assert.equal(decoder.baseSeq('live_status'), 10);

  // Delta against the held base reconstructs the exact full snapshot.
  const next = liveSnapshot(11);
  next.live_replies = ['Checking the files. Done.'];
  const delta = decoder.decode({
    action: 'live_status', owned_snapshot_seq: 11,
    snapshot_delta: { v: 1, kind: 'delta', seq: 11, base_seq: 10 },
    patch: diffSnapshot(first, next),
  });
  assert.deepEqual(delta, { kind: 'snapshot', snapshot: next });

  // Base mismatch (missed frame) is a gap, and the base is untouched.
  assert.deepEqual(decoder.decode({
    action: 'live_status', owned_snapshot_seq: 13,
    snapshot_delta: { v: 1, kind: 'delta', seq: 13, base_seq: 12 },
    patch: { $obj: {} },
  }), { kind: 'resync', reason: 'gap' });
  assert.equal(decoder.baseSeq('live_status'), 11);

  // Unknown-version delta cannot be applied; unknown-version full can.
  assert.deepEqual(decoder.decode({
    action: 'live_status', owned_snapshot_seq: 12,
    snapshot_delta: { v: 99, kind: 'delta', seq: 12, base_seq: 11 },
    patch: { $obj: {} },
  }), { kind: 'resync', reason: 'version' });
  const futureFull = liveSnapshot(12);
  assert.deepEqual(decoder.decode({
    ...futureFull, snapshot_delta: { v: 99, kind: 'full', seq: 12 },
  }), { kind: 'snapshot', snapshot: futureFull });

  // Legacy plain snapshot (no envelope) passes through and re-bases.
  const legacy = liveSnapshot(20);
  assert.deepEqual(decoder.decode(legacy), { kind: 'snapshot', snapshot: legacy });
  assert.equal(decoder.baseSeq('live_status'), 20);

  // Malformed patch against a matching base resyncs.
  assert.deepEqual(decoder.decode({
    action: 'live_status', owned_snapshot_seq: 21,
    snapshot_delta: { v: 1, kind: 'delta', seq: 21, base_seq: 20 },
    patch: { nope: 1 },
  }), { kind: 'resync', reason: 'malformed' });

  // Reset (reconnect) drops every base.
  decoder.reset();
  assert.equal(decoder.baseSeq('live_status'), undefined);
});

test('decoder: status and live bases are independent, request_id reattached', () => {
  const decoder = new SnapshotDeltaDecoder();
  const status = {
    action: 'status', owned_snapshot_seq: 5, owned_busy: true,
    sessions: [{ id: '__companion__', title: 'Chat' }], request_id: 'status-1',
  };
  const decodedFull = decoder.decode({
    ...status, snapshot_delta: { v: 1, kind: 'full', seq: 5 },
  });
  assert.deepEqual(decodedFull.snapshot, status);

  // A live frame interleaves without disturbing the status base.
  decoder.decode({ ...liveSnapshot(6), snapshot_delta: { v: 1, kind: 'full', seq: 6 } });

  const nextStatus = { ...status, owned_snapshot_seq: 7, owned_busy: false };
  const { request_id: _ignored, ...statusBase } = status;
  const { request_id: _ignoredNext, ...nextBase } = nextStatus;
  const decodedDelta = decoder.decode({
    action: 'status', owned_snapshot_seq: 7, request_id: 'status-2',
    snapshot_delta: { v: 1, kind: 'delta', seq: 7, base_seq: 5 },
    patch: diffSnapshot(statusBase, nextBase),
  });
  assert.deepEqual(decodedDelta.snapshot, { ...nextStatus, request_id: 'status-2' });
  assert.equal(decoder.baseSeq('status'), 7);
  assert.equal(decoder.baseSeq('live_status'), 6);
});
