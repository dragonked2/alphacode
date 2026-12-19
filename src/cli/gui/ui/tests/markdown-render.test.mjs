import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/views/ConversationView.tsx', import.meta.url), 'utf8');
const start = source.indexOf('function MarkdownParts(');
assert.ok(start >= 0);
// Slice MarkdownParts up to the next top-level declaration so the test does
// not depend on which helper happens to follow it in the module.
const stop = source.slice(start + 1).search(/\n(?:const|function|export) /);
assert.ok(stop > 0);
const end = start + 1 + stop;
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

test('thinking delimiters keep original Unicode offsets and exact tag names', async () => {
  const start = source.indexOf('function extractThinking(');
  assert.ok(start >= 0);
  // Stop at the next top-level declaration rather than a specific neighbour.
  const stop = source.slice(start + 1).search(/\n(?:const|function|export) /);
  assert.ok(stop > 0);
  const end = start + 1 + stop;
  const code = ts.transpileModule('export ' + source.slice(start, end), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
  const { extractThinking } = await import('data:text/javascript;base64,' + Buffer.from(code).toString('base64'));
  assert.deepEqual(extractThinking('<THINK>\u0130\u0130</think>Answer', true), {
    thinking: '\u0130\u0130', cleanContent: 'Answer', active: false,
  });
  assert.deepEqual(extractThinking('<thought>partial</think>', true), {
    thinking: 'partial</think>', cleanContent: '', active: true,
  });
});
