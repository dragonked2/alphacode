import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  enforcePreviewAttributePolicy,
  isAttributeAllowed,
  sanitizePreviewHtml,
} from '../src/utils/previewSanitizer.ts';

// sanitizePreviewHtml needs a DOM, so the browser build exercises the actual
// scrubbing. These tests pin the policy that the scrubber applies: which
// attributes may survive, and therefore which active constructs cannot.
// The per-tag enforcement itself is driven through the exported hook logic
// (`enforcePreviewAttributePolicy`), which runs identically with or without
// a DOM; the sanitizePreviewHtml tests below additionally run end-to-end
// whenever the environment provides a DOM DOMPurify can use, and skip
// visibly when it cannot.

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

// The hook logic DOMPurify invokes per attribute: it must keep exactly the
// attributes the per-tag table allows for that tag, even when the flat
// ALLOWED_ATTR list DOMPurify starts from would let them through.
function hookDecision(tagName, attrName) {
  const data = { attrName, keepAttr: true };
  enforcePreviewAttributePolicy(tagName, data);
  return data.keepAttr;
}

test('the sanitize hook drops href/src on tags that do not allow them', () => {
  // DOMPurify nodeName is upper-case for HTML elements.
  assert.equal(hookDecision('DIV', 'href'), false);
  assert.equal(hookDecision('A', 'src'), false);
  assert.equal(hookDecision('IMG', 'href'), false);
  assert.equal(hookDecision('P', 'src'), false);
  assert.equal(hookDecision('TD', 'href'), false);
});

test('the sanitize hook keeps each tag its own attributes', () => {
  assert.equal(hookDecision('A', 'href'), true);
  assert.equal(hookDecision('IMG', 'src'), true);
  assert.equal(hookDecision('IMG', 'alt'), true);
  assert.equal(hookDecision('TD', 'colspan'), true);
  assert.equal(hookDecision('TH', 'scope'), true);
  assert.equal(hookDecision('COL', 'span'), true);
  assert.equal(hookDecision('SPAN', 'colspan'), false);
});

test('the sanitize hook still drops handlers, styles and shared-attr abuse', () => {
  assert.equal(hookDecision('IMG', 'onerror'), false);
  assert.equal(hookDecision('A', 'onclick'), false);
  assert.equal(hookDecision('DIV', 'style'), false);
  assert.equal(hookDecision('DIV', 'title'), true);
  assert.equal(hookDecision('DIV', 'aria-label'), true);
});

// End-to-end coverage of sanitizePreviewHtml itself. DOMPurify needs a DOM;
// plain Node has none, so probe once and skip visibly there — the hook-logic
// tests above still pin the enforcement in that environment.
const domAvailable = (() => {
  try {
    return !sanitizePreviewHtml('<script>probe</script>').includes('script');
  } catch {
    return false;
  }
})();

test('sanitizePreviewHtml enforces per-tag attributes end to end', t => {
  if (!domAvailable) return t.skip('no DOM available to DOMPurify in this environment');
  const out = sanitizePreviewHtml(
    '<div href="https://example.com">x</div>' +
      '<a src="https://example.com/i.png" href="https://example.com">y</a>' +
      '<img href="https://example.com" src="https://example.com/i.png" alt="i">',
  );
  assert.ok(!out.includes('<div href'), out);
  assert.ok(!out.includes('<a src'), out);
  assert.ok(out.includes('<a href="https://example.com">'), out);
  assert.ok(!out.includes('<img href'), out);
  assert.ok(out.includes('src="https://example.com/i.png"'), out);
  assert.ok(out.includes('alt="i"'), out);
});

test('sanitizePreviewHtml strips active content and unsafe URLs', t => {
  if (!domAvailable) return t.skip('no DOM available to DOMPurify in this environment');
  const out = sanitizePreviewHtml(
    '<p onclick="evil()">hi</p><script>alert(1)</script>' +
      '<a href="javascript:alert(1)">bad</a>' +
      '<img src="https://example.com/ok.png" onerror="evil()">',
  );
  assert.ok(!out.includes('onclick'), out);
  assert.ok(!out.includes('<script'), out);
  assert.ok(!out.includes('javascript:'), out);
  assert.ok(!out.includes('onerror'), out);
  assert.ok(out.includes('https://example.com/ok.png'), out);
});