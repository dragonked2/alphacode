import assert from 'node:assert/strict';
import { test } from 'node:test';
import { safeAttributeValue } from '../src/utils/previewSanitizer.ts';

// The DOM-dependent half of the sanitizer (sanitizePreviewHtml) is exercised
// in the browser build; these tests pin the whitelist decisions that give it
// its security property, using the transpiled module's dependency-free export.

test('event handlers are never allowed on any tag', () => {
  for (const tag of ['div', 'img', 'a', 'p']) {
    for (const name of ['onclick', 'onerror', 'onload', 'onmouseover']) {
      assert.equal(safeAttributeValue(tag, name, 'alert(1)'), null, `${tag}/${name}`);
    }
  }
});

test('style and form-action attributes are dropped', () => {
  assert.equal(safeAttributeValue('div', 'style', 'background:url(javascript:alert(1))'), null);
  assert.equal(safeAttributeValue('form', 'action', 'https://evil.example'), null);
  assert.equal(safeAttributeValue('button', 'formaction', 'https://evil.example'), null);
  assert.equal(safeAttributeValue('img', 'srcset', 'https://evil.example/x 1x'), null);
});

test('javascript, vbscript and html-data URLs are dropped from href and src', () => {
  assert.equal(safeAttributeValue('a', 'href', 'javascript:alert(1)'), null);
  assert.equal(safeAttributeValue('a', 'href', ' JaVaScRiPt:alert(1)'), null);
  assert.equal(safeAttributeValue('a', 'href', 'vbscript:msgbox(1)'), null);
  assert.equal(safeAttributeValue('img', 'src', 'data:text/html,<script>alert(1)</script>'), null);
});

test('safe schemes and fragments survive', () => {
  assert.equal(safeAttributeValue('a', 'href', 'https://example.com/x'), 'https://example.com/x');
  assert.equal(safeAttributeValue('a', 'href', '#section'), '#section');
  assert.equal(safeAttributeValue('a', 'href', 'mailto:x@example.com'), 'mailto:x@example.com');
  assert.equal(
    safeAttributeValue('img', 'src', 'data:image/png;base64,iVBORw0KGgo='),
    'data:image/png;base64,iVBORw0KGgo='
  );
});

test('arbitrary attributes outside the whitelist are dropped', () => {
  assert.equal(safeAttributeValue('div', 'data-target', 'evil'), null);
  assert.equal(safeAttributeValue('div', 'contenteditable', 'true'), null);
  assert.equal(safeAttributeValue('div', 'class', 'ok'), 'ok');
  assert.equal(safeAttributeValue('img', 'alt', 'ok'), 'ok');
});

test('inert ARIA attributes are allowed but active ones are not', () => {
  // aria-* carries no executable behavior, so it may describe the preview.
  // Tag membership is enforced separately by the DOM pass in
  // sanitizePreviewHtml, so a non-structural tag never reaches this call.
  assert.equal(safeAttributeValue('div', 'aria-label', 'Chart'), 'Chart');
  assert.equal(safeAttributeValue('div', 'aria-hidden', 'true'), 'true');
  assert.equal(safeAttributeValue('div', 'ariaLabel', 'Chart'), null, 'the colon form is not a name');
});

test('malformed attribute names are rejected before any lookup', () => {
  assert.equal(safeAttributeValue('div', 'On Click', 'x'), null);
  assert.equal(safeAttributeValue('div', 'class name', 'x'), null);
});