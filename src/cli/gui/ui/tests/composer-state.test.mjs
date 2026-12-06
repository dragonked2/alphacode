import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/composerState.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const {
  CAD_BYTE_LIMIT,
  CAD_EXTENSIONS,
  CAD_FILE_TYPES,
  CAD_UPLOAD_CHUNK_BYTES,
  PASTE_FOLD_MIN_CHARS,
  cadAttachmentReference,
  cadChunkCount,
  composerPrimaryAction,
  composedPromptBytes,
  isCadFileName,
  shouldFoldPaste,
  utf8ByteLength,
} = mod;

test('primary action follows turn state and draft presence', () => {
  assert.equal(composerPrimaryAction(false, false), 'send');
  assert.equal(composerPrimaryAction(false, true), 'send');
  assert.equal(composerPrimaryAction(true, false), 'stop');
  assert.equal(composerPrimaryAction(true, true), 'queue');
});

test('large pastes fold only past the threshold', () => {
  assert.equal(shouldFoldPaste('x'.repeat(PASTE_FOLD_MIN_CHARS)), false);
  assert.equal(shouldFoldPaste('x'.repeat(PASTE_FOLD_MIN_CHARS + 1)), true);
});

test('part-based byte accounting matches the assembled prompt', () => {
  const draft = '  Explain this  ';
  const textPart = { name: 'Pasted content', bytes: utf8ByteLength('line one\nline two'), kind: 'text' };
  const imagePart = { name: 'diagram.png', bytes: 12345, kind: 'image' };
  const restoredPart = { name: 'old.png', bytes: 999, kind: 'restored-image' };
  const assembled = [
    'Explain this',
    `Attachment ${JSON.stringify(textPart.name)}\nline one\nline two`,
    `Image attachment ${JSON.stringify(imagePart.name)}`,
  ].join('\n\n');
  assert.equal(
    composedPromptBytes(draft, [textPart, imagePart, restoredPart]),
    utf8ByteLength(assembled),
  );
  assert.equal(composedPromptBytes('', []), 0);
});

test('CAD classification is by extension, case-insensitive, and closed', () => {
  for (const ext of CAD_EXTENSIONS) {
    assert.equal(isCadFileName(`model.${ext}`), true, ext);
    assert.equal(isCadFileName(`MODEL.${ext.toUpperCase()}`), true, ext);
  }
  assert.equal(isCadFileName('floor plan.dxf'), true);
  assert.equal(isCadFileName('notes.txt'), false);
  assert.equal(isCadFileName('photo.png'), false);
  assert.equal(isCadFileName('archive.dxf.zip'), false);
  assert.equal(isCadFileName('dxf'), false);
  assert.equal(isCadFileName('.dxf'), false);
  assert.equal(isCadFileName('model.'), false);
  assert.equal(CAD_FILE_TYPES, '.dxf,.ifc,.stl,.obj,.svg');
});

test('CAD upload constants mirror the cad_inspect cap and chunking', () => {
  assert.equal(CAD_BYTE_LIMIT, 64 * 1024 * 1024);
  assert.equal(cadChunkCount(0), 0);
  assert.equal(cadChunkCount(1), 1);
  assert.equal(cadChunkCount(CAD_UPLOAD_CHUNK_BYTES), 1);
  assert.equal(cadChunkCount(CAD_UPLOAD_CHUNK_BYTES + 1), 2);
  assert.equal(cadChunkCount(CAD_BYTE_LIMIT), CAD_BYTE_LIMIT / CAD_UPLOAD_CHUNK_BYTES);
});

test('CAD attachments enter the prompt as a path reference only', () => {
  const path = '/home/user/.alphacode/uploads/session_1/tower.ifc';
  const reference = cadAttachmentReference('tower.ifc', path, 50 * 1024 * 1024);
  assert.ok(reference.startsWith('CAD attachment "tower.ifc"\n'));
  assert.ok(reference.includes(`Saved at: ${path}`));
  assert.ok(reference.includes('cad_inspect'));
  // A 50 MiB model must cost the prompt only its reference string: the
  // part-based accounting and the assembled prompt agree, and both are
  // nowhere near the file's byte size.
  const cadPart = { name: 'tower.ifc', bytes: 50 * 1024 * 1024, kind: 'cad', path };
  const assembled = ['Inspect this model', reference].join('\n\n');
  assert.equal(composedPromptBytes('Inspect this model', [cadPart]), utf8ByteLength(assembled));
  assert.ok(composedPromptBytes('Inspect this model', [cadPart]) < 1024);
});
