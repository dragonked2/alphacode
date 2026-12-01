//! Sanitising preview for the desktop's HTML file preview.
//!
//! The preview renders untrusted file content in an iframe with `sandbox=""`
//! (an opaque origin, no scripts, no navigation) and a strict CSP. That frame
//! is the security boundary. This module is the second layer: it reduces the
//! markup to a small, explicit whitelist before it ever reaches the frame, so
//! a future CSP regression or a browser that ignores `srcdoc` sandboxing still
//! has no active content to execute.
//!
//! The whitelist is why this is not "just an innerHTML assignment": the result
//! is rebuilt element by element from a fixed tag/attribute table, and the
//! original `source` string is never interpolated into output. Everything that
//! is not allowed is dropped (tag removed, attribute removed, or text kept as
//! text — never parsed as markup).

/** Elements whose content is inert and may be kept verbatim as text. */
const DROP_WITH_CONTENT = [
  'script',
  'noscript',
  'template',
  'iframe',
  'frame',
  'frameset',
  'object',
  'embed',
  'applet',
  'math',
  'svg',
  'link',
  'meta',
  'base',
  'audio',
  'video',
  'source',
  'track',
];

/** Tags allowed in the sanitised document. Anything else is unwrapped: the
 * element is dropped but its children keep rendering. */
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
 * Event handlers (`on*`), `style`, and URL-bearing attributes that could carry
 * `javascript:` are deliberately absent. */
const ALLOWED_ATTRS: Record<string, string[]> = {
  '*': ['title', 'lang', 'dir', 'class', 'role'],
  a: ['href'],
  img: ['src', 'alt', 'width', 'height'],
  td: ['colspan', 'rowspan'],
  th: ['colspan', 'rowspan', 'scope'],
  col: ['span'],
  colgroup: ['span'],
};

/** Attribute values that are safe URL schemes for `href`/`src`. */
const SAFE_URL = /^(?:https?:|mailto:|tel:|data:image\/(?:png|jpe?g|gif|webp|avif);base64,)/i;
const DANGEROUS_URL = /^\s*(?:javascript|vbscript|data:text\/html)/i;

function isAllowedTag(tag: string): boolean {
  return ALLOWED_TAGS.includes(tag);
}

/** Return a safe attribute value, or `null` when the attribute must be
 * dropped. URL attributes are scheme-checked; everything else is kept as-is. */
export function safeAttributeValue(tag: string, name: string, value: string): string | null {
  if (!/^[a-z][a-z0-9-]*$/.test(name)) return null;
  if (name.startsWith('on')) return null;
  if (name === 'style' || name === 'srcset' || name === 'formaction' || name === 'action') return null;
  // ARIA state is inert, so it may pass; the generic table still governs
  // everything else.
  const ariaAllowed = /^aria-[a-z]+$/.test(name);
  const allowed = ariaAllowed || (ALLOWED_ATTRS[tag] ?? []).includes(name) || ALLOWED_ATTRS['*'].includes(name);
  if (!allowed) return null;
  if (name === 'href' || name === 'src') {
    if (DANGEROUS_URL.test(value)) return null;
    // Relative URLs in a preview resolve to nothing useful and can be
    // surprising; keep only the explicit safe schemes plus `#fragment`.
    if (!SAFE_URL.test(value) && !value.startsWith('#')) return null;
  }
  return value;
}

function sanitizeNode(node: Node, doc: Document): Node | null {
  if (node.nodeType === Node.TEXT_NODE) {
    return doc.createTextNode(node.textContent ?? '');
  }
  if (node.nodeType !== Node.ELEMENT_NODE) {
    return null;
  }
  const element = node as Element;
  const tag = element.localName.toLowerCase();
  if (DROP_WITH_CONTENT.includes(tag)) return null;
  if (!isAllowedTag(tag)) {
    // Unknown wrapper: drop the element, keep its children.
    const fragment = doc.createDocumentFragment();
    for (const child of Array.from(element.childNodes)) {
      const clean = sanitizeNode(child, doc);
      if (clean) fragment.appendChild(clean);
    }
    return fragment;
  }
  const clean = doc.createElement(tag);
  for (const attr of Array.from(element.attributes)) {
    const name = attr.name.toLowerCase();
    const value = safeAttributeValue(tag, name, attr.value);
    if (value !== null) {
      // Use the sanitised value for URL attributes and the raw value
      // otherwise; never interpolate markup.
      clean.setAttribute(name, value);
    }
  }
  for (const child of Array.from(element.childNodes)) {
    const childClean = sanitizeNode(child, doc);
    if (childClean) clean.appendChild(childClean);
  }
  return clean;
}

/** Serialise a whitelisted subtree back to HTML. No string from the input is
 * ever spliced into output except as escaped text or a validated attribute
 * value returned by `safeAttributeValue`. */
function serialize(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) {
    return (node.textContent ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;');
  }
  if (node.nodeType !== Node.ELEMENT_NODE) return '';
  const element = node as Element;
  const tag = element.localName;
  let out = `<${tag}`;
  for (const attr of Array.from(element.attributes)) {
    const value = attr.value
      .replace(/&/g, '&amp;')
      .replace(/"/g, '&quot;')
      .replace(/</g, '&lt;');
    out += ` ${attr.name}="${value}"`;
  }
  out += '>';
  if (tag === 'br' || tag === 'hr' || tag === 'img' || tag === 'wbr' || tag === 'col') {
    return out;
  }
  for (const child of Array.from(element.childNodes)) {
    out += serialize(child);
  }
  return `${out}</${tag}>`;
}

/** Reduce untrusted HTML to the allowed subset. Returns a string that is safe
 * to place in `srcdoc` for a sandboxed frame: no scripts, no event handlers,
 * no javascript: URLs, and every text node re-escaped. */
export function sanitizePreviewHtml(source: string): string {
  const parser = new DOMParser();
  const parsed = parser.parseFromString(source, 'text/html');
  const body = parsed.body;
  const outputDoc = document.implementation.createHTMLDocument('');
  const container = outputDoc.createElement('div');
  if (body) {
    for (const child of Array.from(body.childNodes)) {
      const clean = sanitizeNode(child, outputDoc);
      if (clean) container.appendChild(clean);
    }
  }
  return serialize(container);
}