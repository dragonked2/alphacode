import { Marked, type Token } from 'marked';
import createDOMPurify from 'dompurify';
import { safeExternalUrl, workspaceFileDestination } from './externalLinks';

const escapeHtml = (text: string) => text.replace(/[&<>"']/g, char => ({
  '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
})[char]!);
// Keep preview-specific attribute hooks isolated from transcript Markdown.
const purifier = typeof window === 'undefined' ? null : createDOMPurify(window);

const parser = new Marked({
  gfm: true,
  breaks: true,
  async: false,
  renderer: {
    // Treat raw HTML as text. Executable previews remain explicitly sandboxed.
    html({ text }) { return escapeHtml(text); },
    link({ href, tokens }) {
      const label = this.parser.parseInline(tokens);
      const url = safeExternalUrl(href);
      if (url) return `<a href="${escapeHtml(url)}">${label}</a>`;
      const file = workspaceFileDestination(href);
      return file ? `<a href="#workspace-file:${encodeURIComponent(file)}" title="${escapeHtml(file)}">${label}</a>` : label;
    },
    // Generated Markdown must not fetch remote images without a user action.
    image({ href, text }) {
      const label = escapeHtml(text || href);
      const url = safeExternalUrl(href);
      return url ? `<a href="${escapeHtml(url)}">${label}</a>` : label;
    },
  },
});

export type MarkdownPart =
  | { kind: 'code'; language: string; code: string }
  | { kind: 'html'; html: string }
  /** A collapsible section the model wrote as <details><summary>…</summary>…</details>. */
  | { kind: 'details'; summary: string; open: boolean; parts: MarkdownPart[] };

const DETAILS_TAG = /<details(\s[^>]*)?>|<\/details>/i;
const SUMMARY_AT_START = /^\s*<summary[^>]*>([\s\S]*?)<\/summary>/i;

/**
 * Keep fenced/indented code as React components, including unfinished fences, and turn
 * <details>/<summary> into real collapsible sections. Every other raw HTML stays text.
 */
export function parseMarkdownParts(content: string): MarkdownPart[] {
  const tokens = parser.lexer(content);
  const root: MarkdownPart[] = [];
  const open: Array<{ summary: string; open: boolean; parts: MarkdownPart[] }> = [];
  let pending: Token[] = [];
  const current = () => (open.length ? open[open.length - 1].parts : root);
  const flush = () => {
    // Blank tokens (the space around a tag) render to nothing; don't add an empty part for them.
    const html = pending.length ? parser.parser(pending) : '';
    if (html.trim()) current().push({ kind: 'html', html });
    pending = [];
  };
  const close = () => {
    const group = open.pop();
    if (group) current().push({ kind: 'details', ...group });
  };
  for (const token of tokens) {
    if (token.type === 'code') {
      flush();
      current().push({ kind: 'code', language: token.lang?.split(/\s+/)[0] || 'code', code: token.text });
      continue;
    }
    if (token.type !== 'html' || !DETAILS_TAG.test(token.text)) {
      pending.push(token);
      continue;
    }
    let rest = token.text;
    for (let tag = DETAILS_TAG.exec(rest); tag; tag = DETAILS_TAG.exec(rest)) {
      const before = rest.slice(0, tag.index);
      if (before.trim()) pending = pending.concat(parser.lexer(before));
      flush();
      rest = rest.slice(tag.index + tag[0].length);
      if (tag[0].startsWith('</')) {
        close();
        continue;
      }
      const summary = SUMMARY_AT_START.exec(rest);
      if (summary) rest = rest.slice(summary[0].length);
      open.push({
        summary: summary ? summary[1].replace(/<[^>]*>/g, '').trim() || 'Details' : 'Details',
        open: /\bopen\b/i.test(tag[1] ?? ''),
        parts: [],
      });
    }
    if (rest.trim()) pending = pending.concat(parser.lexer(rest));
  }
  flush();
  // A section the model never closed (still streaming) stays open around what has arrived.
  while (open.length) close();
  return root;
}

/** Defense in depth: only structural Markdown survives into the live DOM. */
export function sanitizeMarkdown(html: string, query?: string): string {
  if (!purifier) return escapeHtml(html);
  const fragment = purifier.sanitize(html, {
    ALLOWED_TAGS: ['p', 'br', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li',
      'blockquote', 'pre', 'code', 'strong', 'em', 'del', 'a', 'table', 'thead', 'tbody',
      'tr', 'th', 'td', 'hr', 'input'],
    ALLOWED_ATTR: ['href', 'title', 'start', 'align', 'type', 'checked', 'disabled'],
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: false,
    ALLOWED_URI_REGEXP: /^(?:https?:|mailto:|tel:|#workspace-file:)/i,
    RETURN_TRUSTED_TYPE: false,
    RETURN_DOM_FRAGMENT: true,
  });
  for (const element of fragment.querySelectorAll('table, pre')) element.setAttribute('tabindex', '0');
  // Let every text block resolve its own direction from its first strong character. (List items follow
  // their list, so bullets and numbers stay on the same side as the text they belong to.)
  for (const element of fragment.querySelectorAll('p, h1, h2, h3, h4, h5, h6, ul, ol, blockquote, th, td')) {
    element.setAttribute('dir', 'auto');
  }
  const serialize = () => {
    const container = document.createElement('div');
    container.append(fragment);
    // `fragment` is DOMPurify output. Appending an already-sanitized node and
    // reading it back cannot reintroduce markup the sanitizer removed; the
    // source-hygiene gate wants that provenance on this line.
    return container.innerHTML; // sanctioned: DOMPurify-sanitized fragment
  };
  const needle = query?.trim();
  if (!needle) return serialize();
  const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
  const nodes: Text[] = [];
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (!node.parentElement?.closest('pre, code')) nodes.push(node);
  }
  const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const pattern = new RegExp(escaped, 'gi');
  for (const node of nodes) {
    const text = node.data;
    let fragment: DocumentFragment | undefined;
    let offset = 0;
    for (const match of text.matchAll(pattern)) {
      fragment ??= document.createDocumentFragment();
      const start = match.index!;
      fragment.append(document.createTextNode(text.slice(offset, start)));
      const mark = document.createElement('mark');
      mark.className = 'ac-search-mark';
      mark.textContent = match[0];
      fragment.append(mark);
      offset = start + match[0].length;
    }
    if (!fragment) continue;
    fragment.append(document.createTextNode(text.slice(offset)));
    node.replaceWith(fragment);
  }
  return serialize();
}
