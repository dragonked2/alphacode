import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// Truth-in-advertising contract: every slash command the GUI menu/palette
// offers must be implemented by the GUI backend (or handled GUI-locally),
// maintainer release commands must never be advertised. /undo, /goal,
// /todos and /diff are implemented by the GUI backend and advertised. Unsupported commands typed by hand are
// intercepted in App.handleSend with a clear message, never sent to the
// model as prompt text.
const read = rel => readFile(new URL(rel, import.meta.url), 'utf8');

function backendSupported(slashRs) {
  const block = slashRs.match(/GUI_SLASH_COMMANDS[^=]*=\s*&\[(.*?)\];/s);
  assert.ok(block, 'GUI_SLASH_COMMANDS not found in slash_commands.rs');
  return new Set([...block[1].matchAll(/"(\/[a-z-]+)"/g)].map(m => m[1]));
}

test('menu advertises only GUI-implemented commands', async () => {
  const [menu, slashRs] = await Promise.all([
    read('../src/components/workbench/SlashCommandsMenu.tsx'),
    read('../../slash_commands.rs'),
  ]);
  const supported = backendSupported(slashRs);
  supported.add('/desktop'); // handled GUI-locally in App.handleSend
  const advertised = [...menu.matchAll(/\{ command: '(\/[a-z-]+)'/g)].map(m => m[1]);
  assert.ok(advertised.length > 0);
  for (const cmd of advertised) {
    assert.ok(supported.has(cmd), `${cmd} is advertised in the GUI menu but not implemented`);
  }
  for (const cmd of ['/undo', '/goal', '/todos', '/diff']) {
    assert.ok(advertised.includes(cmd), `${cmd} must be advertised (backend implements it)`);
    assert.ok(supported.has(cmd), `${cmd} must be implemented by the GUI backend`);
  }
});

test('maintainer commands are never advertised in menu or palette', async () => {
  const [menu, palette, app, truth] = await Promise.all([
    read('../src/components/workbench/SlashCommandsMenu.tsx'),
    read('../src/components/modals/CommandPalette.tsx'),
    read('../src/App.tsx'),
    read('../src/utils/slashTruth.ts'),
  ]);
  for (const cmd of ['/commit-push', '/fast-release', '/remote-release']) {
    assert.ok(!menu.includes(`command: '${cmd}'`), `${cmd} in menu`);
    assert.ok(!palette.includes(`slash: '${cmd}'`), `${cmd} in palette`);
    // ...but typing one is intercepted with a clear message, not prompted.
    assert.ok(truth.includes(`'${cmd}'`), `${cmd} must be in the maintainer gate list`);
  }
  assert.ok(app.includes('isMaintainerSlashCommand(slashName)'), 'App.handleSend gates maintainer commands');
  assert.ok(!palette.includes("sendToEngine('/undo')"), 'palette must not prompt /undo as model text');
});

test('backend list endpoint advertises only GUI-flagged commands', async () => {
  const sessionOps = await read('../../session_operations.rs');
  assert.ok(
    sessionOps.includes('registered_gui_command_entries'),
    'slash_commands_list must use the GUI-flagged registry subset',
  );
  assert.ok(
    !/fn slash_commands_list[\s\S]{0,2000}registered_command_entries\(\)/.test(sessionOps),
    'slash_commands_list must not advertise the full TUI registry',
  );
});

test('typed unsupported slash commands are intercepted, not prompted', async () => {
  const app = await read('../src/App.tsx');
  assert.ok(app.includes('executeSlashCommand'), 'supported commands route via executeSlashCommand');
  assert.ok(app.includes('was not sent to the model'), 'unsupported commands explain they were not sent');
});

test('menu and palette advertise /mode /agent /goal /todos /diff /undo', async () => {
  const [menu, palette, slashRs] = await Promise.all([
    read('../src/components/workbench/SlashCommandsMenu.tsx'),
    read('../src/components/modals/CommandPalette.tsx'),
    read('../../slash_commands.rs'),
  ]);
  const supported = backendSupported(slashRs);
  for (const cmd of ['/mode', '/agent', '/goal', '/todos', '/diff', '/undo']) {
    assert.ok(supported.has(cmd), `${cmd} implemented by GUI backend`);
    assert.ok(menu.includes(`command: '${cmd}'`), `${cmd} in composer menu`);
    assert.ok(palette.includes(`slash: '${cmd}'`), `${cmd} in command palette`);
  }
  // Palette slash chips must be implemented GUI-locally or by backend.
  const guiLocal = new Set(['/save', '/unsave', '/rename', '/auth', '/effort', '/cancel', '/swarm']);
  for (const match of palette.matchAll(/slash: '(\/[a-z-]+)'/g)) {
    assert.ok(
      supported.has(match[1]) || guiLocal.has(match[1]),
      `${match[1]} advertised in palette but not implemented`,
    );
  }
});

test('custom commands are dynamic in menu, palette, and typed routing', async () => {
  const [menu, palette, app, sessionOps] = await Promise.all([
    read('../src/components/workbench/SlashCommandsMenu.tsx'),
    read('../src/components/modals/CommandPalette.tsx'),
    read('../src/App.tsx'),
    read('../../session_operations.rs'),
  ]);
  assert.ok(sessionOps.includes('load_custom_commands'), 'backend advertises custom commands');
  assert.ok(menu.includes('dynamicSlashEntries'), 'menu merges dynamic entries');
  assert.ok(palette.includes('dynamicSlashEntries'), 'palette merges dynamic entries');
  assert.ok(palette.includes('onSlashCommands'), 'palette subscribes to backend list');
  assert.ok(
    app.includes('isGuiSlashCommand(slashName, bridge.getSlashCommands())'),
    'typed custom commands route to backend instead of being rejected',
  );
});
