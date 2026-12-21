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
  assert.equal(out.files[1].path, 'C:\\x\\part.dxf');
});

test('binary document attachment keeps its saved path for opening from chat history', () => {
  const out = m.splitUserMessage('Review this\n\nFile attachment "report.pdf"\nSaved at: C:\\work\\uploads\\report.pdf\nSize: 1024 bytes. The original file was saved without changing its bytes.');
  assert.deepEqual(out.files[0], {
    kind: 'document', name: 'report.pdf', bytes: 1024, path: 'C:\\work\\uploads\\report.pdf',
  });
});

test('sent archive cards retain the count of files omitted from the readable bundle', () => {
  const out = m.splitUserMessage('Review this project\n\nFile attachment "project.zip"\nSaved at: C:\\work\\uploads\\project.zip\nSize: 1024 bytes. Text files not included in the readable bundle: 3. The original file was saved without changing its bytes.');
  assert.equal(out.files[0].kind, 'document');
  assert.equal(out.files[0].archiveOmitted, 3);
});

test('archive origin survives in sent binary attachment history', () => {
  const out = m.splitUserMessage('Review this model\n\nCAD attachment "models/tower.ifc"\nExtracted from archive: project-bundle.zip\nSaved at: C:\\work\\uploads\\tower.ifc\nSize: 1024 bytes.');
  assert.deepEqual(out.files[0], {
    kind: 'cad', name: 'models/tower.ifc', bytes: 1024,
    path: 'C:\\work\\uploads\\tower.ifc', archiveSource: 'project-bundle.zip',
  });
});

test('quoted archive origins are decoded for saved binary attachments', () => {
  const archiveSource = 'project "one".zip';
  const out = m.splitUserMessage(`Review this model\n\nCAD attachment "models/tower.ifc"\nExtracted from archive: ${JSON.stringify(archiveSource)}\nSaved at: C:\\work\\uploads\\tower.ifc\nSize: 1024 bytes.`);
  assert.equal(out.files[0].archiveSource, archiveSource);
});

test('archive origin survives in bundled text attachment history without changing file contents', () => {
  const archiveSource = 'project "one"\nbackup.zip';
  const sent = `Review the extracted source\n\nAttachment "contents — project.zip (2 files).txt"\nExtracted from archive: ${JSON.stringify(archiveSource)}\n--- FILE "src/main.rs" ---\nfn main() {}\n--- END FILE "src/main.rs" ---`;
  const out = m.splitUserMessage(sent);
  assert.equal(out.files[0].archiveSource, archiveSource);
  assert.equal(out.files[0].text, '--- FILE "src/main.rs" ---\nfn main() {}\n--- END FILE "src/main.rs" ---');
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
