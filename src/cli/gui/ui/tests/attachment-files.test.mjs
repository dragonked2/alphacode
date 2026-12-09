import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/attachmentFiles.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const MIB = 1024 * 1024;
const opts = {
  canAttachImages: true,
  isCad: name => /\.(dxf|stl|ifc|obj|svg)$/i.test(name),
  textLimit: 3 * MIB,
  cadLimit: 64 * MIB,
  imageTotalLimit: 4 * MIB,
  maxAttachments: 6,
};
const file = (name, type, size) => ({ name, type, size });

test('classification by kind', () => {
  assert.deepEqual(m.classifyAttachment(file('a.png', 'image/png', 10), opts), { ok: true, kind: 'image' });
  assert.deepEqual(m.classifyAttachment(file('main.rs', '', 10), opts), { ok: true, kind: 'text' });
  assert.deepEqual(m.classifyAttachment(file('notes', 'text/plain', 10), opts), { ok: true, kind: 'text' });
  assert.deepEqual(m.classifyAttachment(file('part.stl', '', 10), opts), { ok: true, kind: 'cad' });
  // a DXF that reports as text must still take the CAD path
  assert.deepEqual(m.classifyAttachment(file('plan.dxf', 'text/plain', 10), opts), { ok: true, kind: 'cad' });
});

test('rejections carry a reason', () => {
  assert.deepEqual(m.classifyAttachment(file('a.txt', 'text/plain', 0), opts), { ok: false, reason: 'empty' });
  assert.deepEqual(m.classifyAttachment(file('a.zip', 'application/zip', 10), opts), { ok: false, reason: 'unsupported' });
  assert.deepEqual(m.classifyAttachment(file('big.txt', 'text/plain', 4 * MIB), opts), { ok: false, reason: 'too-large' });
  assert.deepEqual(m.classifyAttachment(file('a.png', 'image/png', 10), { ...opts, canAttachImages: false }), {
    ok: false,
    reason: 'images-unsupported',
  });
});

test('a bad file does not sink the batch', () => {
  const plan = m.planAttachments(
    [file('ok.ts', '', 5), file('bad.zip', 'application/zip', 5), file('shot.png', 'image/png', 5)],
    { count: 0, imageBytes: 0 },
    opts,
  );
  assert.deepEqual(plan.accepted.map(a => a.file.name), ['ok.ts', 'shot.png']);
  assert.deepEqual(plan.rejected, [{ name: 'bad.zip', reason: 'unsupported' }]);
});

test('count and image-total limits take existing attachments into account', () => {
  const full = m.planAttachments([file('a.txt', 'text/plain', 1)], { count: 6, imageBytes: 0 }, opts);
  assert.deepEqual(full.rejected, [{ name: 'a.txt', reason: 'limit-count' }]);
  const images = m.planAttachments(
    [file('a.png', 'image/png', 3 * MIB), file('b.png', 'image/png', 2 * MIB)],
    { count: 0, imageBytes: 0 },
    opts,
  );
  assert.deepEqual(images.accepted.map(a => a.file.name), ['a.png']);
  assert.deepEqual(images.rejected, [{ name: 'b.png', reason: 'limit-images' }]);
});

test('rejection summary is readable in both languages and caps the list', () => {
  const one = [{ name: 'x.zip', reason: 'unsupported' }];
  assert.equal(m.rejectionSummary(one, false), 'Some files were not attached: "x.zip" is not a supported file type.');
  assert.ok(m.rejectionSummary(one, true).includes('«x.zip»'));
  const many = Array.from({ length: 5 }, (_, i) => ({ name: `f${i}`, reason: 'empty' }));
  assert.ok(m.rejectionSummary(many, false).endsWith('and 2 more.'));
  assert.equal(m.rejectionSummary([], false), '');
});

test('formatBytes and drag detection', () => {
  assert.equal(m.formatBytes(512), '512 B');
  assert.equal(m.formatBytes(2048), '2.0 KiB');
  assert.equal(m.formatBytes(3 * MIB), '3.0 MiB');
  assert.equal(m.isFileDrag(['text/plain', 'Files']), true);
  assert.equal(m.isFileDrag(['text/plain']), false);
  assert.equal(m.isFileDrag(null), false);
});
