/**
 * Sanitising preview for the desktop's HTML file preview.
 *
 * The preview renders untrusted file content in an iframe with `sandbox=""`
 * (an opaque origin, no scripts, no navigation) and a strict CSP. That frame
 * is the security boundary. This module is the second layer: it reduces the
 * markup to a small, explicit whitelist before it ever reaches the frame, so
 * a future CSP regression or a browser that ignores `srcdoc` sandboxing still
 * has no active content to execute.
 *
 * DOMPurify is the sanitiser (a recognised, actively maintained one) and this
 * module holds the policy: a fixed tag and attribute table, an explicit URL
 * scheme allowlist, and no `style` at all (the frame's own CSP already owns
 * presentation). The result is the only HTML that reaches `srcdoc`.
 */

import DOMPurify from 'dompurify';

/** Tags allowed in the sanitised document. Anything else is dropped. */
const ALLOWED_TAGS = [
  'a', 'abbr', 'address', 'article', 'aside', 'b', 'blockquote', 'br',
  'caption', 'cite', 'code', 'col', 'colgroup', 'dd', 'del', 'details',
  'dfn', 'div', 'dl', 'dt', 'em', 'figcaption', 'figure', 'footer', 'h1',
  'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hr', 'i', 'img', 'ins', 'kbd',
  'li', 'main', 'mark', 'nav', 'ol', 'p', 'pre', 'q', 's', 'samp',
  'section', 'small', 'span', 'strong', 'sub', 'summary', 'sup', 'table',
  'tbody', 'td', 'tfoot', 'th', 'thead', 'time', 'tr', 'u', 'ul', 'var', 'wbr',
];

/** Attributes allowed per tag, plus `*` for attributes allowed everywhere.
 * `style` is deliberately absent everywhere. */
const ALLOWED_ATTRS: Record<string, string[]> = {
  '*': ['title', 'lang', 'dir', 'class', 'role'],
  a: ['href'],
  img: ['src', 'alt', 'width', 'height'],
  td: ['colspan', 'rowspan'],
  th: ['colspan', 'rowspan', 'scope'],
  col: ['span'],
  colgroup: ['span'],
};

const FLAT_ATTRS = Array.from(new Set([...ALLOWED_ATTRS['*'], ...Object.values(ALLOWED_ATTRS).flat()]));

/** The subset of DOMPurify's `uponSanitizeAttribute` hook data the policy
 * reads and writes. Kept structural so tests can drive the hook logic with
 * plain objects, without a DOM. */
export interface PreviewAttributeHookData {
  attrName: string;
  keepAttr: boolean;
}

/**
 * The per-tag attribute policy, applied by the `uponSanitizeAttribute`
 * hook below. DOMPurify's own `ALLOWED_ATTR` is a flat list, so without
 * this hook `href` would survive on a `div` and `src` on an anchor just
 * because some other tag allows them; the hook drops every attribute the
 * per-tag table does not allow for the tag it actually appears on.
 */
export function enforcePreviewAttributePolicy(tagName: string, data: PreviewAttributeHookData): void {
  if (!isAttributeAllowed(tagName.toLowerCase(), data.attrName)) {
    data.keepAttr = false;
  }
}

// In the browser the default export is a live DOMPurify instance bound to
// `window`; in a windowless environment (the Node unit tests) it is the
// unbound factory, which has no `addHook` — and `sanitizePreviewHtml` is
// never called there. Register the hook only on a live instance.
if (typeof DOMPurify.addHook === 'function') {
  DOMPurify.addHook('uponSanitizeAttribute', (node, data) => {
    enforcePreviewAttributePolicy(node.nodeName, data);
  });
}

/** URL schemes that may appear in `href`/`src`. No `javascript:`, no
 * `vbscript:`, and no `data:` except images. */
const ALLOWED_URI_REGEXP = /^(?:https?:|mailto:|tel:|data:image\/(?:png|jpe?g|gif|webp|avif);base64,|#)/i;

/**
 * Reduce untrusted HTML to the allowed subset.
 *
 * Returns a string that is safe to place in `srcdoc` for a sandboxed frame: no
 * scripts, no event handlers, no `javascript:` URLs, no inline styles, and no
 * `data:` documents.
 */
export function sanitizePreviewHtml(source: string): string {
  return DOMPurify.sanitize(source, {
    ALLOWED_TAGS,
    ALLOWED_ATTR: FLAT_ATTRS,
    ALLOWED_URI_REGEXP,
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: true,
    // Never resolve or rewrite relative links against the app's origin.
    ALLOW_UNKNOWN_PROTOCOLS: false,
    FORBID_TAGS: ['style', 'script', 'svg', 'math', 'iframe', 'object', 'embed', 'form', 'input', 'button', 'link', 'meta', 'base'],
    FORBID_ATTR: ['style', 'srcset', 'formaction', 'action', 'ping'],
    // A string-in/string-out call: no DOM node ever crosses the boundary,
    // so nothing the caller holds is mutated. The flat ALLOWED_ATTR list is
    // only DOMPurify's first pass — the `uponSanitizeAttribute` hook
    // registered above narrows it to the per-tag table before any
    // attribute survives.
    RETURN_DOM: false,
    RETURN_DOM_FRAGMENT: false,
    SANITIZE_DOM: true,
    KEEP_CONTENT: true,
  }) as unknown as string;
}

/** Exposed for the tests: the attribute policy in one place. */
export function isAttributeAllowed(tag: string, name: string): boolean {
  if (!/^[a-z][a-z0-9-]*$/.test(name)) return false;
  if (name.startsWith('on')) return false;
  if (/^aria-[a-z]+$/.test(name)) return true;
  return (ALLOWED_ATTRS[tag] ?? []).includes(name) || ALLOWED_ATTRS['*'].includes(name);
}