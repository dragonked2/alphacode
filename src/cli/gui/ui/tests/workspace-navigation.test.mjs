import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/workspaceNavigation.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const nav = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('selectChatForWorkspace restores the remembered chat for the target folder', () => {
  const chats = [
    { id: 'a1', workingDir: 'C:\\Projects\\Alpha', timestamp: 100, messages: [{}] },
    { id: 'a2', workingDir: 'C:\\Projects\\Alpha', timestamp: 200, messages: [{}] },
    { id: 'b1', workingDir: 'C:\\Projects\\Beta', timestamp: 150, messages: [{}] },
  ];
  const map = nav.setLastChatForWorkspace({}, 'c:/projects/alpha/', 'a1');
  assert.equal(
    nav.selectChatForWorkspace({ workspaceDir: 'C:\\Projects\\Alpha', chats, lastChatByWorkspace: map }),
    'a1',
  );
  assert.equal(
    nav.selectChatForWorkspace({ workspaceDir: 'C:\\Projects\\Beta', chats, lastChatByWorkspace: map }),
    'b1',
  );
  assert.equal(
    nav.selectChatForWorkspace({ workspaceDir: 'C:\\Projects\\Empty', chats, lastChatByWorkspace: map }),
    null,
  );
});

test('selectChatForWorkspace skips deleted or foreign chats and falls back to newest', () => {
  const chats = [
    { id: 'a1', workingDir: '/repo/a', timestamp: 100, messages: [{}] },
    { id: 'a2', workingDir: '/repo/a', timestamp: 300, messages: [{}] },
    { id: 'b1', workingDir: '/repo/b', timestamp: 999, messages: [{}] },
  ];
  // Remembered chat belongs to another workspace or was deleted -> pick newest in /repo/a.
  assert.equal(
    nav.selectChatForWorkspace({
      workspaceDir: '/repo/a',
      chats,
      lastChatByWorkspace: { '/repo/a': 'b1' },
    }),
    'a2',
  );
  assert.equal(
    nav.selectChatForWorkspace({
      workspaceDir: '/repo/a',
      chats,
      lastChatByWorkspace: { '/repo/a': 'a2' },
      deletedIds: new Set(['a2']),
    }),
    'a1',
  );
});

test('needsBackendResume returns true for parked chats that are not currently owned', () => {
  assert.equal(nav.needsBackendResume({ chatId: 'sess_a', ownedSessionId: 'sess_b' }), true);
  assert.equal(nav.needsBackendResume({ chatId: 'sess_a', ownedSessionId: '' }), true);
  assert.equal(nav.needsBackendResume({ chatId: 'sess_a', ownedSessionId: 'sess_a' }), false);
  assert.equal(nav.needsBackendResume({ chatId: '__companion__', ownedSessionId: 'sess_b' }), false);
});

test('map cleanup removes deleted workspaces and deleted chats case-insensitively on Windows', () => {
  let map = nav.setLastChatForWorkspace({}, 'C:\\Repo\\One', 'c1');
  map = nav.setLastChatForWorkspace(map, 'C:\\Repo\\Two', 'c2');
  map = nav.setLastChatForWorkspace(map, 'c:/repo/one/', 'c3');
  assert.equal(Object.keys(map).length, 2);
  assert.equal(nav.getLastChatForWorkspace(map, 'C:\\REPO\\ONE'), 'c3');

  const withoutChat = nav.removeChatIdFromLastChatMap(map, 'c3');
  assert.equal(nav.getLastChatForWorkspace(withoutChat, 'C:\\Repo\\One'), null);
  assert.equal(nav.getLastChatForWorkspace(withoutChat, 'C:\\Repo\\Two'), 'c2');

  const withoutWs = nav.removeWorkspaceFromLastChatMap(map, 'c:/repo/two');
  assert.equal(nav.getLastChatForWorkspace(withoutWs, 'C:\\Repo\\Two'), null);
  assert.equal(nav.getLastChatForWorkspace(withoutWs, 'C:\\Repo\\One'), 'c3');
});

test('workspaceActivityCounts tallies background working and attention chats', () => {
  assert.deepEqual(
    nav.workspaceActivityCounts([
      { activity: 'working' },
      { activity: 'attention' },
      { activity: 'working' },
      {},
    ]),
    { working: 2, attention: 1 },
  );
});
