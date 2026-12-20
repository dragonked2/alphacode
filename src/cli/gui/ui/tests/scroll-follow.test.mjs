import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/scrollFollow.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const { FollowFrame, ScrollFollower, isAtLatest, distanceFromLatest, isScrollbarPointer, isUpwardReadingGesture, isUpwardReadingKey } = mod;

test('explicit upward input interrupts a pending automatic jump', () => {
  const follower = new ScrollFollower();
  follower.noteProgrammaticScroll(2000);
  follower.pause();
  assert.equal(follower.handleContentGrowth(), false);
  assert.equal(follower.handleScroll({ scrollHeight: 2000, scrollTop: 900, clientHeight: 500 }), false);
  follower.followLatest();
  assert.equal(follower.handleContentGrowth(), true);
});

test('a transcript shorter than the viewport settles at zero', () => {
  const follower = new ScrollFollower();
  follower.noteProgrammaticScroll(200);
  assert.equal(follower.handleScroll({ scrollHeight: 200, scrollTop: 0, clientHeight: 500 }), true);
  assert.equal(follower.handleScroll({ scrollHeight: 1000, scrollTop: 0, clientHeight: 500 }), true);
});

test('at-latest is measured against a threshold, not exact equality', () => {
  assert.equal(distanceFromLatest({ scrollHeight: 1000, scrollTop: 500, clientHeight: 470 }), 30);
  assert.equal(isAtLatest({ scrollHeight: 1000, scrollTop: 500, clientHeight: 470 }), true);
  assert.equal(isAtLatest({ scrollHeight: 1000, scrollTop: 400, clientHeight: 470 }), false);
});

test('scrolling up unpins, scrolling back to the bottom re-pins', () => {
  const follower = new ScrollFollower();
  assert.equal(follower.isFollowing, true);
  assert.equal(
    follower.handleScroll({ scrollHeight: 2000, scrollTop: 400, clientHeight: 500 }),
    false,
  );
  assert.equal(follower.isFollowing, false);
  assert.equal(follower.handleContentGrowth(), false);
  assert.equal(
    follower.handleScroll({ scrollHeight: 2000, scrollTop: 1490, clientHeight: 500 }),
    true,
  );
  assert.equal(follower.handleContentGrowth(), true);
});

test('a small scrollbar drag pauses follow even inside the latest threshold', () => {
  const follower = new ScrollFollower();
  follower.handleScroll({ scrollHeight: 2000, scrollTop: 1460, clientHeight: 500 });
  assert.equal(follower.isFollowing, true);
  // A 12px upward drag is still within the 48px follow zone, but it is
  // deliberate history navigation and must survive the next stream growth.
  assert.equal(follower.handleScroll({ scrollHeight: 2000, scrollTop: 1448, clientHeight: 500 }), false);
  assert.equal(follower.isFollowing, false);
  assert.equal(follower.handleContentGrowth(), false);
});

test('a small upward drag still pauses when stream growth lands in the same frame', () => {
  const follower = new ScrollFollower();
  follower.handleScroll({ scrollHeight: 2000, scrollTop: 1490, clientHeight: 500 });
  assert.equal(follower.isFollowing, true);
  // The stream grew by 12px while the scrollbar drag moved upward by 2px.
  // The resulting gap is still inside the usual threshold, so direction is
  // the only reliable signal that the user chose to read history.
  assert.equal(follower.handleScroll({ scrollHeight: 2012, scrollTop: 1488, clientHeight: 500 }), false);
  assert.equal(follower.isFollowing, false);
  assert.equal(follower.handleContentGrowth(), false);
});

test('a programmatic follow scroll cannot unpin itself while settling', () => {
  const follower = new ScrollFollower();
  // We jump to the bottom of a 2000px transcript in a 500px viewport.
  follower.followLatest();
  follower.noteProgrammaticScroll(2000);
  // A transient scroll event mid-jump reports a position far from the
  // bottom; it must not unpin the view.
  assert.equal(
    follower.handleScroll({ scrollHeight: 2000, scrollTop: 900, clientHeight: 500 }),
    true,
  );
  // The landing event (at the recorded target) keeps us pinned and ends
  // the settling window.
  assert.equal(
    follower.handleScroll({ scrollHeight: 2000, scrollTop: 1500, clientHeight: 500 }),
    true,
  );
  // After settling, a genuine scroll up unpins again.
  assert.equal(
    follower.handleScroll({ scrollHeight: 2000, scrollTop: 800, clientHeight: 500 }),
    false,
  );
});

test('content growth during the settling window preserves a landed follow jump', () => {
  const follower = new ScrollFollower();
  follower.followLatest();
  follower.noteProgrammaticScroll(2000);
  // The jump reached the old bottom while the reply grew. The resize
  // observer should still be allowed to move to the new bottom.
  assert.equal(
    follower.handleScroll({ scrollHeight: 2600, scrollTop: 1500, clientHeight: 500 }),
    true,
  );
  assert.equal(follower.handleContentGrowth(), true);
  assert.equal(follower.handleScroll({ scrollHeight: 2600, scrollTop: 1500, clientHeight: 500 }), true);
  follower.pause();
  assert.equal(follower.handleScroll({ scrollHeight: 2600, scrollTop: 800, clientHeight: 500 }), false);
});

test('later anchored layout growth stays pinned after the target has landed', () => {
  const follower = new ScrollFollower();
  follower.followLatest();
  follower.noteProgrammaticScroll(2000, 1500);
  assert.equal(follower.handleScroll({ scrollHeight: 2000, scrollTop: 1500, clientHeight: 500 }), true);
  assert.equal(follower.handleScroll({ scrollHeight: 3600, scrollTop: 2100, clientHeight: 500 }), true);
  assert.equal(follower.handleScroll({ scrollHeight: 4000, scrollTop: 800, clientHeight: 500 }), false);
});

test('real upward movement still wins when content expands during a jump', () => {
  const follower = new ScrollFollower();
  follower.followLatest();
  follower.noteProgrammaticScroll(2000, 1500);
  assert.equal(
    follower.handleScroll({ scrollHeight: 2600, scrollTop: 900, clientHeight: 500 }),
    false,
  );
});

test('growth while a follow jump is in flight waits for the resize correction', () => {
  const follower = new ScrollFollower();
  follower.noteProgrammaticScroll(2000);
  assert.equal(follower.handleScroll({ scrollHeight: 2600, scrollTop: 900, clientHeight: 500 }), true);
  assert.equal(follower.handleScroll({ scrollHeight: 2600, scrollTop: 1200, clientHeight: 500 }), true);
  assert.equal(follower.handleContentGrowth(), true);
  follower.pause();
  assert.equal(follower.handleScroll({ scrollHeight: 2600, scrollTop: 900, clientHeight: 500 }), false);
});

test('sending a prompt re-pins via followLatest even after scrolling up', () => {
  const follower = new ScrollFollower();
  follower.handleScroll({ scrollHeight: 2000, scrollTop: 100, clientHeight: 500 });
  assert.equal(follower.isFollowing, false);
  follower.followLatest();
  assert.equal(follower.isFollowing, true);
  assert.equal(follower.handleContentGrowth(), true);
});


function frameQueue() {
  let nextId = 0;
  const callbacks = new Map();
  const frame = new FollowFrame(
    cb => {
      const id = nextId++;
      callbacks.set(id, cb);
      return id;
    },
    id => callbacks.delete(id),
  );
  return { frame, callbacks };
}

test('message, resize and image notifications share one frame, including a zero ID', () => {
  const { frame, callbacks } = frameQueue();
  let runs = 0;
  const follow = () => runs++;
  frame.enqueue(follow);
  frame.enqueue(follow);
  frame.enqueue(follow);
  assert.equal(callbacks.size, 1);
  assert.equal(runs, 0);
  const first = callbacks.get(0);
  callbacks.delete(0);
  first();
  assert.equal(runs, 1);
  frame.enqueue(follow);
  assert.equal(callbacks.size, 1);
});

test('pause or search can cancel a queued follow even if its callback was already captured', () => {
  const { frame, callbacks } = frameQueue();
  const reads = [];
  frame.enqueue(() => reads.push('stale'));
  const stale = callbacks.get(0);
  frame.cancel();
  frame.enqueue(() => reads.push('current'));
  stale();
  callbacks.get(1)();
  assert.deepEqual(reads, ['current']);
});

test('cancel is a no-op when there is no pending frame', () => {
  const { frame, callbacks } = frameQueue();
  frame.cancel();
  frame.enqueue(() => {});
  frame.cancel();
  frame.cancel();
  assert.equal(callbacks.size, 0);
});

test('small upward gestures stay paused inside the normal follow zone', () => {
  const follower = new ScrollFollower();
  follower.noteProgrammaticScroll(2000, 1500);
  follower.pause(true);
  assert.equal(follower.handleScroll({ scrollHeight: 2000, scrollTop: 1494, clientHeight: 500 }), false);
  assert.equal(follower.handleContentGrowth(), false);
  assert.equal(follower.handleScroll({ scrollHeight: 2010, scrollTop: 1509.5, clientHeight: 500 }), true);
});

test('an upward gesture at the latest position pauses before streaming growth', () => {
  assert.equal(isUpwardReadingGesture(-0.5, false, true), true);
  assert.equal(isUpwardReadingGesture(-12, true, true), false);
  assert.equal(isUpwardReadingGesture(12, false, true), false);
  assert.equal(isUpwardReadingGesture(-12, false, false), false);
  const follower = new ScrollFollower();
  follower.followLatest();
  // Small trackpad deltas are still explicit upward intent.
  follower.pause(true);
  assert.equal(follower.isFollowing, false);
  assert.equal(follower.handleContentGrowth(), false);
  assert.equal(follower.handleScroll({ scrollHeight: 2010, scrollTop: 1500, clientHeight: 500 }), false);
  assert.equal(follower.handleContentGrowth(), false);
});

test('keyboard history shortcuts pause follow, including Shift+Space', () => {
  for (const key of ['ArrowUp', 'PageUp', 'Home']) assert.equal(isUpwardReadingKey(key, false), true);
  assert.equal(isUpwardReadingKey(' ', true), true);
  assert.equal(isUpwardReadingKey(' ', false), false);
  assert.equal(isUpwardReadingKey('ArrowDown', false), false);
});

test('scrollbar-edge pointer intent pauses follow before a drag moves the transcript', () => {
  assert.equal(isScrollbarPointer(3, 0, 800, 0), true);
  assert.equal(isScrollbarPointer(796, 0, 800, 17), true);
  assert.equal(isScrollbarPointer(782, 0, 800, 18), true);
  assert.equal(isScrollbarPointer(781, 0, 800, 18), false);
  assert.equal(isScrollbarPointer(400, 0, 800, 17), false);
});
