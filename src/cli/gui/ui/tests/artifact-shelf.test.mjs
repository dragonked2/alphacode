import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/artifactShelf.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { artifactIdentityKey, artifactsForChat, restoreWorkspaceArtifacts, workspaceRelativeArtifactPath } = await import(`data:text/javascript;base64,${Buffer.from(outputText).toString('base64')}`);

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
