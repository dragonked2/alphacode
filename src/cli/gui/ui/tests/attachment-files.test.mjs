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
  assert.deepEqual(m.classifyAttachment(file('Makefile', '', 10), opts), { ok: true, kind: 'text' });
  assert.deepEqual(m.classifyAttachment(file('workspace/.env.example', '', 10), opts), { ok: true, kind: 'text' });
  assert.deepEqual(m.classifyAttachment(file('part.stl', '', 10), opts), { ok: true, kind: 'cad' });
  // a DXF that reports as text must still take the CAD path
  assert.deepEqual(m.classifyAttachment(file('plan.dxf', 'text/plain', 10), opts), { ok: true, kind: 'cad' });
  assert.deepEqual(m.classifyAttachment(file('project.7z', 'application/x-7z-compressed', 10), opts), { ok: true, kind: 'document' });
  assert.deepEqual(m.classifyAttachment(file('backup.RAR', 'application/vnd.rar', 10), opts), { ok: true, kind: 'document' });
  assert.equal(m.classifyReusableBinaryName('backup.RAR'), 'document');
  assert.equal(m.classifyReusableBinaryName('part.stl'), 'cad');
  assert.equal(m.classifyReusableBinaryName('notes.txt'), null);
  assert.equal(m.classifyReusableBinaryName('image.gif'), null);
  assert.equal(m.isReusableImageName('chart.png'), true);
  assert.equal(m.isReusableImageName('photo.JPEG'), true);
  assert.equal(m.isReusableImageName('animation.gif'), false);
  for (const extension of ['zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', 'zst']) {
    assert.deepEqual(m.classifyAttachment(file(`backup.tar.${extension}`, '', 10), opts), { ok: true, kind: 'document' });
  }
});

test('rejections carry a reason', () => {
  assert.deepEqual(m.classifyAttachment(file('a.txt', 'text/plain', 0), opts), { ok: false, reason: 'empty' });
  assert.deepEqual(m.classifyAttachment(file('big.txt', 'text/plain', 4 * MIB), opts), { ok: false, reason: 'too-large' });
  assert.deepEqual(m.classifyAttachment(file('a.png', 'image/png', 10), { ...opts, canAttachImages: false }), {
    ok: false,
    reason: 'images-unsupported',
  });
});

test('a bad file does not sink the batch', () => {
  const plan = m.planAttachments(
    [file('ok.ts', '', 5), file('bad.exe', 'application/octet-stream', 5), file('shot.png', 'image/png', 5)],
    { count: 0, imageBytes: 0 },
    opts,
  );
  assert.deepEqual(plan.accepted.map(a => a.file.name), ['ok.ts', 'shot.png']);
  assert.deepEqual(plan.rejected, [{ name: 'bad.exe', reason: 'unsupported' }]);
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

test('rejected attachment identity is preserved when filenames collide', () => {
  const archiveEntry = file('same.txt', 'text/plain', 1);
  const unrelatedFile = file('same.txt', 'text/plain', 1);
  const plan = m.planAttachments(
    [archiveEntry, unrelatedFile],
    { count: opts.maxAttachments - 1, imageBytes: 0 },
    opts,
  );
  assert.equal(plan.accepted[0].file, archiveEntry);
  assert.equal(plan.rejectedFiles[0], unrelatedFile);
});

test('rejection summary is readable in both languages and caps the list', () => {
  const one = [{ name: 'x.bin', reason: 'unsupported' }];
  assert.equal(m.rejectionSummary(one, false), 'Some files were not attached: "x.bin" is not a supported attachment type; try text or code, an image, a document, CAD, ZIP/TAR/GZIP/TAR.GZ, or an intact 7z/RAR/BZIP2/XZ/Zstandard archive.');
  assert.ok(m.rejectionSummary(one, true).includes('«x.bin»'));
  assert.equal(m.rejectionSummary([{ name: 'large.txt', reason: 'too-large' }], false), 'Some files were not attached: "large.txt" exceeds the size limit; choose a smaller file or split it.');
  const many = Array.from({ length: 5 }, (_, i) => ({ name: `f${i}`, reason: 'empty' }));
  assert.ok(m.rejectionSummary(many, false).endsWith('and 2 more.'));
  assert.match(m.rejectionSummary([{ name: 'extra.txt', reason: 'limit-count' }], false), /attachment limit is full; remove an attached file, then try again/);
  assert.match(m.rejectionSummary([{ name: 'extra.txt', reason: 'limit-count' }], true), /أزل مرفقًا ثم حاول مرة أخرى/);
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
