import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/undoDelete.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { createUndoDelete } = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);

const DELAY = 5000;

/** Manual clock so timing assertions are exact instead of sleeping. */
function harness({ commit } = {}) {
  let now = 0;
  let nextHandle = 1;
  const timers = new Map();
  const commits = [];
  const errors = [];
  let state = { pending: null, hiddenIds: new Set() };

  const ctl = createUndoDelete({
    delayMs: DELAY,
    commit: item => {
      commits.push(item.id);
      return commit ? commit(item) : undefined;
    },
    onChange: next => {
      state = next;
    },
    onError: (item, error) => errors.push({ id: item.id, error }),
    setTimer: (callback, ms) => {
      const handle = nextHandle++;
      timers.set(handle, { at: now + ms, callback });
      return handle;
    },
    clearTimer: handle => timers.delete(handle),
  });

  return {
    ctl,
    commits,
    errors,
    get state() {
      return state;
    },
    get timersLeft() {
      return timers.size;
    },
    advance(ms) {
      now += ms;
      for (const [handle, timer] of [...timers]) {
        if (timer.at <= now) {
          timers.delete(handle);
          timer.callback();
        }
      }
    },
  };
}

const chat = id => ({ id, title: `chat ${id}` });
/** A commit that stays in flight until the test resolves or rejects it. */
function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}
const settled = () => new Promise(resolve => setImmediate(resolve));

test('a requested delete is hidden and waits out the undo window', () => {
  const h = harness();
  h.ctl.request(chat('a'));
  assert.equal(h.state.pending.id, 'a');
  assert.ok(h.state.hiddenIds.has('a'));
  assert.deepEqual(h.commits, []);
});

test('the real delete runs exactly when the window ends, not before', async () => {
  const h = harness();
  h.ctl.request(chat('a'));
  h.advance(DELAY - 1);
  assert.deepEqual(h.commits, [], 'one millisecond early');
  h.advance(1);
  assert.deepEqual(h.commits, ['a']);
  assert.equal(h.state.pending, null);
  await settled();
});

test('undo inside the window restores the item and nothing is ever deleted', () => {
  const h = harness();
  h.ctl.request(chat('a'));
  h.advance(DELAY - 1);
  assert.equal(h.ctl.undo(), true);
  assert.equal(h.state.pending, null);
  assert.ok(!h.state.hiddenIds.has('a'), 'row is visible again');
  h.advance(DELAY * 3);
  assert.deepEqual(h.commits, [], 'no delete after a successful undo');
  assert.equal(h.timersLeft, 0);
});

test('undo with nothing pending, or after the window closed, is a no-op', async () => {
  const h = harness();
  assert.equal(h.ctl.undo(), false);
  h.ctl.request(chat('a'));
  h.advance(DELAY);
  assert.equal(h.ctl.undo(), false, 'too late: the delete already started');
  assert.deepEqual(h.commits, ['a']);
  await settled();
});

test('consecutive deletes: the second commits the first immediately and only one waits', async () => {
  const slow = deferred();
  const h = harness({ commit: item => (item.id === 'a' ? slow.promise : undefined) });

  h.ctl.request(chat('a'));
  h.advance(1000);
  h.ctl.request(chat('b'));

  assert.deepEqual(h.commits, ['a'], 'a is committed as soon as b is requested');
  assert.equal(h.state.pending.id, 'b', 'b is the only one in its undo window');
  assert.equal(h.timersLeft, 1, 'a is not waiting on a stale timer');

  // b can still be undone even though a is being committed.
  assert.equal(h.ctl.undo(), true);
  assert.ok(h.state.hiddenIds.has('a'), 'a stays hidden while its delete is in flight');
  assert.ok(!h.state.hiddenIds.has('b'));

  slow.resolve();
  await settled();
  assert.equal(h.state.hiddenIds.size, 0);
  assert.deepEqual(h.commits, ['a']);
});

test('three quick deletes commit in order and never double-commit', async () => {
  const h = harness();
  h.ctl.request(chat('a'));
  h.ctl.request(chat('b'));
  h.ctl.request(chat('c'));
  h.advance(DELAY);
  h.advance(DELAY);
  await settled();
  assert.deepEqual(h.commits, ['a', 'b', 'c']);
});

test('an item stays hidden while its delete is still in flight (no flash back)', async () => {
  const inFlight = deferred();
  const h = harness({ commit: () => inFlight.promise });
  h.ctl.request(chat('a'));
  h.advance(DELAY);
  assert.equal(h.state.pending, null, 'the undo window is over');
  assert.ok(h.state.hiddenIds.has('a'), 'but the row must stay hidden until the backend finishes');
  inFlight.resolve();
  await settled();
  assert.ok(!h.state.hiddenIds.has('a'));
});

test('unmount flush commits the pending delete once and cancels the timer', async () => {
  const h = harness();
  h.ctl.request(chat('a'));
  h.ctl.flush();
  assert.deepEqual(h.commits, ['a']);
  assert.equal(h.timersLeft, 0);
  h.advance(DELAY * 2);
  h.ctl.flush();
  await settled();
  assert.deepEqual(h.commits, ['a'], 'no second commit from the old timer or a second flush');
});

test('flush with nothing pending does nothing', () => {
  const h = harness();
  h.ctl.flush();
  assert.deepEqual(h.commits, []);
  assert.equal(h.state.hiddenIds.size, 0);
});

test('a failed delete brings the item back and reports the error', async () => {
  const boom = new Error('backend refused');
  const h = harness({ commit: () => Promise.reject(boom) });
  h.ctl.request(chat('a'));
  h.advance(DELAY);
  assert.ok(h.state.hiddenIds.has('a'), 'hidden while the attempt is running');
  await settled();
  assert.ok(!h.state.hiddenIds.has('a'), 'visible again after the failure');
  assert.deepEqual(h.errors, [{ id: 'a', error: boom }]);
});

test('a delete that throws synchronously is handled the same way', async () => {
  const boom = new Error('threw');
  const h = harness({
    commit: () => {
      throw boom;
    },
  });
  h.ctl.request(chat('a'));
  h.advance(DELAY);
  assert.ok(!h.state.hiddenIds.has('a'));
  assert.deepEqual(h.errors, [{ id: 'a', error: boom }]);
  await settled();
});

test('one failed delete does not cancel or block the next one', async () => {
  const h = harness({ commit: item => (item.id === 'a' ? Promise.reject(new Error('no')) : undefined) });
  h.ctl.request(chat('a'));
  h.ctl.request(chat('b'));
  await settled();
  assert.equal(h.errors.length, 1);
  assert.equal(h.state.pending.id, 'b', 'b is still waiting in its window');
  h.advance(DELAY);
  await settled();
  assert.deepEqual(h.commits, ['a', 'b']);
  assert.equal(h.state.hiddenIds.size, 0);
});
