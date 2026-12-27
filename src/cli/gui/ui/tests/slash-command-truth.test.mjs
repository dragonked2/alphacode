import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// Truth-in-advertising contract: every slash command the GUI menu/palette
// offers must be implemented by the GUI backend (or handled GUI-locally),
// maintainer release commands must never be advertised, and /undo (not
// implemented) must not be offered. Unsupported commands typed by hand are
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
  assert.ok(!advertised.includes('/undo'), '/undo must not be advertised until implemented');
});

test('maintainer commands are never advertised in menu or palette', async () => {
  const [menu, palette, app] = await Promise.all([
    read('../src/components/workbench/SlashCommandsMenu.tsx'),
    read('../src/components/modals/CommandPalette.tsx'),
    read('../src/App.tsx'),
  ]);
  for (const cmd of ['/commit-push', '/fast-release', '/remote-release']) {
    assert.ok(!menu.includes(`command: '${cmd}'`), `${cmd} in menu`);
    assert.ok(!palette.includes(`slash: '${cmd}'`), `${cmd} in palette`);
    // ...but typing one is intercepted with a clear message, not prompted.
    assert.ok(app.includes(`'${cmd}'`), `${cmd} must be gated in App.handleSend`);
  }
  assert.ok(!palette.includes("slash: '/undo'"), '/undo must not be in the palette');
  assert.ok(!palette.includes("sendToEngine('/undo')"), 'palette must not prompt /undo');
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
