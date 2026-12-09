import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const transpile = source => ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
const dataUrl = source => 'data:text/javascript;base64,' + Buffer.from(source).toString('base64');
const externalSource = transpile(await readFile(new URL('../src/utils/externalLinks.ts', import.meta.url), 'utf8'));
const externalModule = dataUrl(externalSource);
const markdownSource = transpile(await readFile(new URL('../src/utils/markdown.ts', import.meta.url), 'utf8'))
  .replace(/from ['"]marked['"]/g, `from ${JSON.stringify(import.meta.resolve('marked'))}`)
  .replace(/from ['"]dompurify['"]/g, `from ${JSON.stringify(import.meta.resolve('dompurify'))}`)
  .replace(/from ['"]\.\/externalLinks['"]/g, `from ${JSON.stringify(externalModule)}`);
const { parseMarkdownParts } = await import(dataUrl(markdownSource));
const { safeExternalUrl, workspaceFileDestination } = await import(externalModule);
const html = content => parseMarkdownParts(content).filter(part => part.kind === 'html').map(part => part.html).join('');

test('transcript Markdown supports tables, nested lists, tasks, and reference links', () => {
  const rendered = html('# Plan\n\n| Name | Status |\n| --- | --- |\n| **Build** | ready |\n\n- [x] done\n  - nested\n\n[Docs][ref]\n\n[ref]: https://example.com/docs');
  assert.match(rendered, /<h1>Plan<\/h1>/);
  assert.match(rendered, /<table>/);
  assert.match(rendered, /<strong>Build<\/strong>/);
  assert.match(rendered, /checked/);
  assert.match(rendered, /<ul>[\s\S]*<ul>/);
  assert.match(rendered, /href="https:\/\/example.com\/docs"/);
});

test('unfinished and embedded fences retain complete code for the copy control', () => {
  const parts = parseMarkdownParts('Before\n\n```js\nconst fence = "```";\nconst value = 1;');
  assert.equal(parts.length, 2);
  assert.deepEqual(parts[1], { kind: 'code', language: 'js', code: 'const fence = "```";\nconst value = 1;' });
});

test('raw HTML stays literal and Markdown images do not fetch automatically', () => {
  const rendered = html('<script>alert(1)</script>\n\n![Example](https://example.com/image.png)\n\n[bad](javascript:alert%281%29)');
  assert.doesNotMatch(rendered, /<script|<img|href="javascript:/i);
  assert.match(rendered, /&lt;script&gt;/);
  assert.match(rendered, /href="https:\/\/example.com\/image.png"/);
  assert.match(rendered, />Example<\/a>/);
});

test('external link policy rejects executable, local-file, and relative destinations', () => {
  for (const value of ['javascript:alert(1)', 'data:text/html,hello', 'file:///C:/private.txt', '/relative', '//example.com']) {
    assert.equal(safeExternalUrl(value), null);
  }
  assert.equal(safeExternalUrl('https://example.com/docs'), 'https://example.com/docs');
  assert.equal(safeExternalUrl('mailto:help@example.com'), 'mailto:help@example.com');
});

test('workspace file links retain literal filenames and discard line-location suffixes', () => {
  assert.equal(workspaceFileDestination('src/a%20b.rs#L40'), 'src/a b.rs');
  assert.equal(workspaceFileDestination('C:/work/main.rs:12:3'), 'C:/work/main.rs');
  assert.equal(workspaceFileDestination('src/$&.rs'), 'src/$&.rs');
  assert.equal(workspaceFileDestination('javascript:alert(1)'), null);
  assert.equal(workspaceFileDestination('file:///private.txt'), null);
  assert.equal(workspaceFileDestination('//remote-share/file'), null);
  assert.equal(workspaceFileDestination('%00bad'), null);
  assert.match(html('[main](src/main.rs:42)'), /href="#workspace-file:src%2Fmain\.rs"/);
});

test('details and summary become a collapsible section around the code inside', () => {
  const parts = parseMarkdownParts('Intro\n\n<details>\n<summary>Other runtimes</summary>\n\n```bash\nnpx serve\n```\n\n</details>\n\nAfter');
  assert.deepEqual(parts.map(p => p.kind), ['html', 'details', 'html']);
  const group = parts[1];
  assert.equal(group.summary, 'Other runtimes');
  assert.equal(group.open, false);
  assert.deepEqual(group.parts.map(p => p.kind), ['code']);
  assert.equal(group.parts[0].code, 'npx serve');
  assert.ok(!parts.some(p => p.kind === 'html' && /details|summary/i.test(p.html)));
});

test('details on one line, open attribute, and an unfinished section', () => {
  const one = parseMarkdownParts('<details> <summary>More</summary>\n\nbody text\n\n</details>');
  assert.equal(one[0].kind, 'details');
  assert.equal(one[0].summary, 'More');
  assert.match(one[0].parts[0].html, /body text/);
  const open = parseMarkdownParts('<details open>\n<summary>Shown</summary>\n\nx\n\n</details>');
  assert.equal(open[0].open, true);
  const streaming = parseMarkdownParts('<details>\n<summary>Still coming</summary>\n\npartial');
  assert.equal(streaming[0].kind, 'details');
  assert.match(streaming[0].parts[0].html, /partial/);
});

test('other raw html is still shown as text', () => {
  const parts = parseMarkdownParts('<script>alert(1)</script>');
  assert.ok(parts.every(p => p.kind === 'html'));
  assert.ok(parts[0].html.includes('&lt;script&gt;'));
});
