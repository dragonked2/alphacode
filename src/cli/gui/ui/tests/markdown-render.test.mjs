import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/views/ConversationView.tsx', import.meta.url), 'utf8');
const start = source.indexOf('function MarkdownParts(');
const end = source.indexOf('\nfunction MarkdownHtml(', start);
assert.ok(start >= 0 && end > start);
const code = ts.transpileModule(`
  import React from 'react';
  function CodeBlock({ code }) { return <pre>{code}</pre>; }
  function MarkdownHtml({ html, highlightQuery }) { return <p data-query={highlightQuery}>{html}</p>; }
  export ${source.slice(start, end)}
`, { compilerOptions: { jsx: ts.JsxEmit.React, module: ts.ModuleKind.ESNext } }).outputText
  .replace(/from ['"]react['"]/g, `from ${JSON.stringify(import.meta.resolve('react'))}`);
const { MarkdownParts } = await import('data:text/javascript;base64,' + Buffer.from(code).toString('base64'));

test('chat renders nested collapsible Markdown, code, and highlighted prose', () => {
  const html = renderToStaticMarkup(React.createElement(MarkdownParts, {
    highlightQuery: 'needle',
    parts: [{ kind: 'details', summary: '<More>', open: true, parts: [
      { kind: 'html', html: 'needle' },
      { kind: 'details', summary: 'Nested', open: false, parts: [
        { kind: 'code', language: 'js', code: 'console.log(1)' },
      ] },
    ] }],
  }));
  assert.match(html, /<details open="">/);
  assert.match(html, /<summary dir="auto">&lt;More&gt;<\/summary>/);
  assert.match(html, /<p data-query="needle">needle<\/p>/);
  assert.match(html, /<details><summary dir="auto">Nested<\/summary><pre>console.log\(1\)<\/pre><\/details>/);
});
