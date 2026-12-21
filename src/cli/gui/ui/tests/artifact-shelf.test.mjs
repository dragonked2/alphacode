import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/artifactShelf.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { artifactIdentityKey, artifactsForChat, artifactsForMessage, loadWorkspaceArtifacts, restoreWorkspaceArtifacts, saveWorkspaceArtifacts, workspaceRelativeArtifactPath } = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);
const toolViewSource = await readFile(new URL('../src/utils/toolView.ts', import.meta.url), 'utf8');
const { outputText: toolViewOutput } = ts.transpileModule(toolViewSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { assistantImageArtifactPaths, deliverablePathsFromText, savedItemPaths } = await import(`data:text/javascript;base64,${Buffer.from(toolViewOutput).toString('base64')}`);

test('explicit report, image and file handoffs survive a storage round trip with chat ownership', () => {
  const data = new Map();
  const storage = {
    getItem: key => data.get(key) ?? null,
    setItem: (key, value) => data.set(key, value),
  };
  const makeArtifact = (path, chatId, updatedAt, source) => {
    const relativePath = workspaceRelativeArtifactPath(path, 'C:/work') ?? path;
    const kind = /\.(?:png|jpe?g|gif|webp|avif|bmp|svg)$/i.test(relativePath) ? 'image'
      : /\.(?:md|markdown|rst|html?|pdf)$/i.test(relativePath) ? 'report' : 'file';
    return { path: relativePath, workingDir: 'C:/work', chatId, updatedAt, kind, source };
  };
  const handedOff = [
    ...deliverablePathsFromText('Download the [final report](deliverables/summary.pdf).')
      .map(path => makeArtifact(path, 'report-chat', 10, 'assistant-deliverable')),
    ...assistantImageArtifactPaths(['C:/work/images/diagram.png'])
      .map(path => makeArtifact(path, 'image-chat', 11, 'assistant-deliverable')),
    ...savedItemPaths('Saved image: C:/work/images/flow.png', 'image_generation')
      .map(path => makeArtifact(path, 'image-chat', 12, 'saved-output')),
    ...deliverablePathsFromText('Here is the file for you: `exports/findings.json`.')
      .map(path => makeArtifact(path, 'file-chat', 13, 'assistant-deliverable')),
    ...deliverablePathsFromText('تم إنشاء الملف: `exports/arabic-result.json`.')
      .map(path => makeArtifact(path, 'arabic-chat', 14, 'assistant-deliverable')),
  ];

  assert.equal(saveWorkspaceArtifacts(handedOff, storage), true);
  const reloaded = loadWorkspaceArtifacts(storage);
  assert.deepEqual(reloaded, [...handedOff].reverse());
  assert.deepEqual(artifactsForChat(reloaded, 'image-chat').map(({ path }) => path), ['images/flow.png', 'images/diagram.png']);
  assert.deepEqual(artifactsForChat(reloaded, 'report-chat').map(({ path }) => path), ['deliverables/summary.pdf']);
  assert.deepEqual(artifactsForMessage(reloaded, 'Download the [final report](deliverables/summary.pdf).').map(({ path }) => path), ['deliverables/summary.pdf']);
  assert.deepEqual(artifactsForMessage(reloaded, 'Here is the file for you: `exports/findings.json`.').map(({ path }) => path), ['exports/findings.json']);
  assert.deepEqual(artifactsForMessage(reloaded, 'تم إنشاء الملف: `exports/arabic-result.json`.').map(({ path }) => path), ['exports/arabic-result.json']);
  assert.deepEqual(deliverablePathsFromText('أرفقت [الملف](exports/linked-arabic.json).'), ['exports/linked-arabic.json']);
  assert.deepEqual(deliverablePathsFromText('تم حفظ الملف إلى exports/saved-arabic.json'), ['exports/saved-arabic.json']);
  assert.deepEqual(artifactsForMessage(reloaded, 'I updated the report; no file handoff here.'), []);
});

test('artifact persistence handles blocked storage and malformed JSON without breaking chat load', () => {
  assert.equal(saveWorkspaceArtifacts([], { setItem() { throw new Error('storage blocked'); } }), false);
  assert.deepEqual(loadWorkspaceArtifacts({ getItem: () => '{bad json' }), []);
});

test('artifact shelf restores explicit handoffs and drops ambiguous files', () => {
  const entries = [
    { path: 'deliverables/report.pdf', workingDir: 'C:/work', updatedAt: 10, kind: 'report', source: 'assistant-deliverable' },
    { path: 'image.png', workingDir: 'C:/work', updatedAt: 11, kind: 'image', source: 'saved-output' },
    { path: 'artifacts/scan.json', workingDir: 'C:/work', updatedAt: 12, kind: 'file', source: 'output-folder' },
    { path: 'src/main.rs', workingDir: 'C:/work', updatedAt: 13, kind: 'file' },
    { path: 'broken.pdf', workingDir: 'C:/work', updatedAt: NaN, kind: 'report', source: 'assistant-deliverable' },
  ];

  const restored = restoreWorkspaceArtifacts(entries);
  assert.deepEqual(restored.map(({ path, source }) => ({ path, source })), [
    { path: 'image.png', source: 'saved-output' },
    { path: 'deliverables/report.pdf', source: 'assistant-deliverable' },
  ]);
});

test('chat handoff cards follow explicit assistant links and respect workspace paths', () => {
  const artifacts = [
    { path: 'exports/Result.JSON', workingDir: 'C:/work', updatedAt: 1, kind: 'file', source: 'assistant-deliverable' },
    { path: 'exports/other.json', workingDir: 'C:/different', updatedAt: 2, kind: 'file', source: 'assistant-deliverable' },
    { path: 'exports/Result.JSON', workingDir: 'C:/work', updatedAt: 3, kind: 'file', source: 'saved-output' },
  ];
  assert.deepEqual(
    artifactsForMessage(artifacts, 'Download [the result](C:/work/exports/result.json).').map(item => item.path),
    ['exports/Result.JSON'],
  );
  assert.deepEqual(artifactsForMessage(artifacts, 'Download [the result](D:/elsewhere/exports/Result.JSON).'), []);
  assert.deepEqual(artifactsForMessage(artifacts, 'Download [a backup](exports/Result.JSON.bak).'), []);
  assert.deepEqual(artifactsForMessage(artifacts, 'I mentioned exports/Result.JSON without a handoff.'), []);
  assert.deepEqual(artifactsForMessage(artifacts, 'تم إنشاء الملف: exports/Result.JSON').map(item => item.path), ['exports/Result.JSON']);
  assert.deepEqual(artifactsForMessage([
    { path: 'exports/Quarter One.pdf', workingDir: 'C:/work', updatedAt: 4, kind: 'report', source: 'assistant-deliverable' },
  ], 'Download [the report](exports/Quarter%20One.pdf).').map(item => item.path), ['exports/Quarter One.pdf']);
});

test('chat handoff cards use their originating assistant message when the reply omits the path', () => {
  const artifacts = [
    { path: 'exports/result.zip', workingDir: 'C:/work', chatId: 'chat-a', messageId: 'assistant-1', updatedAt: 1, kind: 'file', source: 'saved-output' },
    { path: 'exports/other.zip', workingDir: 'C:/work', chatId: 'chat-a', messageId: 'assistant-2', updatedAt: 2, kind: 'file', source: 'saved-output' },
    { path: 'exports/legacy.zip', workingDir: 'C:/work', chatId: 'chat-a', updatedAt: 3, kind: 'file', source: 'saved-output' },
  ];
  assert.deepEqual(
    artifactsForMessage(artifacts, 'Done, I created the archive.', 'assistant-1').map(item => item.path),
    ['exports/result.zip'],
  );
  assert.deepEqual(artifactsForMessage(artifacts, 'Done.', 'assistant-2').map(item => item.path), ['exports/other.zip']);
  assert.deepEqual(artifactsForMessage(artifacts, 'Done.', 'assistant-3'), []);
  assert.deepEqual(
    restoreWorkspaceArtifacts(artifacts).filter(item => item.messageId).map(item => item.messageId),
    ['assistant-2', 'assistant-1'],
  );
});

test('artifact shelf rejects malformed persisted values', () => {
  assert.deepEqual(restoreWorkspaceArtifacts(null), []);
  assert.deepEqual(restoreWorkspaceArtifacts([
    { path: 'x', workingDir: ' ', updatedAt: 1, kind: 'file', source: 'saved-output' },
    { path: '  ', workingDir: 'C:/work', updatedAt: 1, kind: 'file', source: 'saved-output' },
    { path: '../outside.txt', workingDir: 'C:/work', updatedAt: 1, kind: 'file', source: 'assistant-deliverable' },
    { path: 'reports/../../outside.txt', workingDir: 'C:/work', updatedAt: 1, kind: 'report', source: 'saved-output' },
  ]), []);
});

test('artifact shelf de-duplicates Windows path variants and keeps the freshest record', () => {
  const restored = restoreWorkspaceArtifacts([
    { path: 'reports/summary.pdf', workingDir: 'C:/work/', updatedAt: 10, kind: 'report', source: 'output-folder' },
    { path: 'Reports\\Summary.pdf', workingDir: 'c:\\work', updatedAt: 20, kind: 'report', source: 'assistant-deliverable' },
  ]);

  assert.deepEqual(restored, [{
    path: 'Reports\\Summary.pdf',
    workingDir: 'c:\\work',
    updatedAt: 20,
    kind: 'report',
    source: 'assistant-deliverable',
  }]);
});

test('artifact identity preserves case-sensitive Unix filenames', () => {
  const restored = restoreWorkspaceArtifacts([
    { path: 'Report.pdf', workingDir: '/tmp/Work', updatedAt: 10, kind: 'report', source: 'assistant-deliverable' },
    { path: 'report.pdf', workingDir: '/tmp/Work', updatedAt: 11, kind: 'report', source: 'assistant-deliverable' },
  ]);
  assert.equal(restored.length, 2);
  assert.notEqual(
    artifactIdentityKey(undefined, '/tmp/Work', 'Report.pdf'),
    artifactIdentityKey(undefined, '/tmp/Work', 'report.pdf'),
  );
  assert.equal(workspaceRelativeArtifactPath('/tmp/Work/Report.pdf', '/tmp/Work'), 'Report.pdf');
  assert.equal(workspaceRelativeArtifactPath('/tmp/work/Report.pdf', '/tmp/Work'), null);
});

test('artifact containment handles Windows case and separator variants', () => {
  assert.equal(workspaceRelativeArtifactPath('c:/work/reports/summary.pdf', 'C:\\Work'), 'reports/summary.pdf');
  assert.equal(workspaceRelativeArtifactPath('C:\\outside\\summary.pdf', 'C:\\Work'), null);
});

test('artifact records from separate chats remain distinct and preserve ownership', () => {
  const restored = restoreWorkspaceArtifacts([
    { path: 'report.pdf', workingDir: 'C:/work', chatId: 'chat-a', updatedAt: 10, kind: 'report', source: 'assistant-deliverable' },
    { path: 'report.pdf', workingDir: 'C:/work', chatId: 'chat-b', updatedAt: 11, kind: 'report', source: 'assistant-deliverable' },
  ]);
  assert.deepEqual(restored.map(({ chatId }) => chatId).sort(), ['chat-a', 'chat-b']);
  assert.equal(restored.length, 2);
});

test('artifact shelf shows only the active chat and keeps legacy records', () => {
  const items = [
    { path: 'a.pdf', workingDir: 'C:/work', chatId: 'chat-a', updatedAt: 10, kind: 'report', source: 'assistant-deliverable' },
    { path: 'b.png', workingDir: 'C:/work', chatId: 'chat-b', updatedAt: 11, kind: 'image', source: 'saved-output' },
    { path: 'legacy.txt', workingDir: 'C:/work', updatedAt: 12, kind: 'file', source: 'assistant-deliverable' },
  ];
  assert.deepEqual(artifactsForChat(items, 'chat-a').map(({ path }) => path), ['a.pdf', 'legacy.txt']);
  assert.deepEqual(artifactsForChat(items, 'chat-b').map(({ path }) => path), ['b.png', 'legacy.txt']);
});
