import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/userMessage.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('plain text has no attachments', () => {
  assert.deepEqual(m.splitUserMessage('  اعمل ملف php  '), { prose: 'اعمل ملف php', files: [] });
});

test('text attachments are separated from the prose and keep their own blank lines', () => {
  const sent = 'Fix this\n\nAttachment "a.rs"\nfn a() {}\n\nfn b() {}\n\nAttachment "b.txt"\nhello';
  const out = m.splitUserMessage(sent);
  assert.equal(out.prose, 'Fix this');
  assert.deepEqual(out.files.map(f => [f.kind, f.name, f.lines]), [['text', 'a.rs', 3], ['text', 'b.txt', 1]]);
  assert.equal(out.files[0].text, 'fn a() {}\n\nfn b() {}');
});

test('image and CAD attachments', () => {
  const sent = 'Look\n\nImage attachment "shot.png"\n\nCAD attachment "part.dxf"\nSaved at: C:\\x\\part.dxf\nSize: 2048 bytes. The file was saved to disk.';
  const out = m.splitUserMessage(sent);
  assert.deepEqual(out.files.map(f => [f.kind, f.name]), [['image', 'shot.png'], ['cad', 'part.dxf']]);
  assert.equal(out.files[1].bytes, 2048);
});

test('only attachments, no prose', () => {
  const out = m.splitUserMessage('Attachment "n.txt"\ndata');
  assert.equal(out.prose, '');
  assert.equal(out.files[0].name, 'n.txt');
});

test('names with quotes and unicode survive', () => {
  const out = m.splitUserMessage('x\n\nAttachment "a \\"b\\" ملف.txt"\nbody');
  assert.equal(out.files[0].name, 'a "b" ملف.txt');
});

test('a quoted word inside the prose is not an attachment', () => {
  const out = m.splitUserMessage('He said Attachment "x" is wrong');
  assert.deepEqual(out.files, []);
});

test('long messages are detected', () => {
  assert.equal(m.isLongMessage('short'), false);
  assert.equal(m.isLongMessage('a\n'.repeat(20)), true);
  assert.equal(m.isLongMessage('x'.repeat(1000)), true);
});
