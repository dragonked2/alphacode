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
  | { kind: 'html'; html: string };

/** Keep fenced/indented code as React components, including unfinished fences. */
export function parseMarkdownParts(content: string): MarkdownPart[] {
  const tokens = parser.lexer(content);
  const parts: MarkdownPart[] = [];
  let pending: Token[] = [];
  const flush = () => {
    if (pending.length) parts.push({ kind: 'html', html: parser.parser(pending) });
    pending = [];
  };
  for (const token of tokens) {
    if (token.type === 'code') {
      flush();
      parts.push({ kind: 'code', language: token.lang?.split(/\s+/)[0] || 'code', code: token.text });
    } else pending.push(token);
  }
  flush();
  return parts;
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
    return container.innerHTML;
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
  for (const node of nodes) {
    const matches = Array.from(node.data.matchAll(new RegExp(escaped, 'gi')));
    if (!matches.length) continue;
    const fragment = document.createDocumentFragment();
    let offset = 0;
    for (const match of matches) {
      const start = match.index!;
      fragment.append(document.createTextNode(node.data.slice(offset, start)));
      const mark = document.createElement('mark');
      mark.className = 'ac-search-mark';
      mark.textContent = match[0];
      fragment.append(mark);
      offset = start + match[0].length;
    }
    fragment.append(document.createTextNode(node.data.slice(offset)));
    node.replaceWith(fragment);
  }
  return serialize();
}
