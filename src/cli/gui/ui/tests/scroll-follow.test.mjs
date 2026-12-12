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
const { ScrollFollower, isAtLatest, distanceFromLatest } = mod;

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
  assert.equal(follower.handleScroll({ scrollHeight: 1000, scrollTop: 0, clientHeight: 500 }), false);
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

test('content growth during the settling window is judged on real metrics', () => {
  const follower = new ScrollFollower();
  follower.followLatest();
  follower.noteProgrammaticScroll(2000);
  // The content grew past the recorded height before our scroll landed:
  // the user is genuinely far from the new bottom, so following ends.
  assert.equal(
    follower.handleScroll({ scrollHeight: 2600, scrollTop: 1500, clientHeight: 500 }),
    false,
  );
});

test('sending a prompt re-pins via followLatest even after scrolling up', () => {
  const follower = new ScrollFollower();
  follower.handleScroll({ scrollHeight: 2000, scrollTop: 100, clientHeight: 500 });
  assert.equal(follower.isFollowing, false);
  follower.followLatest();
  assert.equal(follower.isFollowing, true);
  assert.equal(follower.handleContentGrowth(), true);
});
