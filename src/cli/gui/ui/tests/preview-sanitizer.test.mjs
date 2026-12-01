import assert from 'node:assert/strict';
import { test } from 'node:test';
import { isAttributeAllowed } from '../src/utils/previewSanitizer.ts';

// sanitizePreviewHtml needs a DOM, so the browser build exercises the actual
// scrubbing. These tests pin the policy that the scrubber applies: which
// attributes may survive, and therefore which active constructs cannot.

test('event handlers are never allowed on any tag', () => {
  for (const tag of ['div', 'img', 'a', 'p']) {
    for (const name of ['onclick', 'onerror', 'onload', 'onmouseover']) {
      assert.equal(isAttributeAllowed(tag, name), false, `${tag}/${name}`);
    }
  }
});

test('style and form/URL-bearing attributes are not allowed', () => {
  for (const name of ['style', 'srcset', 'formaction', 'action', 'ping']) {
    assert.equal(isAttributeAllowed('div', name), false, name);
    assert.equal(isAttributeAllowed('img', name), false, name);
  }
});

test('href survives only on anchors and src only on images', () => {
  assert.equal(isAttributeAllowed('a', 'href'), true);
  assert.equal(isAttributeAllowed('div', 'href'), false);
  assert.equal(isAttributeAllowed('img', 'src'), true);
  assert.equal(isAttributeAllowed('img', 'href'), false);
});

test('safe shared attributes and inert ARIA survive', () => {
  for (const name of ['title', 'lang', 'dir', 'class', 'role']) {
    assert.equal(isAttributeAllowed('div', name), true, name);
  }
  assert.equal(isAttributeAllowed('div', 'aria-label'), true);
  assert.equal(isAttributeAllowed('img', 'alt'), true);
});

test('arbitrary attributes outside the whitelist are dropped', () => {
  assert.equal(isAttributeAllowed('div', 'data-target'), false);
  assert.equal(isAttributeAllowed('div', 'contenteditable'), false);
});

test('malformed attribute names are rejected before any lookup', () => {
  assert.equal(isAttributeAllowed('div', 'On Click'), false);
  assert.equal(isAttributeAllowed('div', 'class name'), false);
});