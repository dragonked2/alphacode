// Slash-command truth shared by the composer menu, the command palette,
// and typed-command routing in App.handleSend: a command may be
// advertised (or accepted when typed) only when the GUI backend
// implements it, it is handled GUI-locally, or the backend's dynamic
// list (`slash_commands`) advertises it — which is how custom commands
// from `.alphacode/commands` reach every GUI surface. Maintainer
// release commands are never advertised or executed from the GUI.

export interface SlashEntryLike {
  name: string;
  help?: string;
  kind?: string;
}

/** Implemented by the GUI backend; mirror of GUI_SLASH_COMMANDS in
 *  src/cli/gui/slash_commands.rs (contract-tested). */
export const GUI_BACKEND_SLASH_COMMANDS = [
  '/compact', '/clear', '/cls', '/rewind', '/copy', '/context', '/info',
  '/usage', '/memory', '/doctor', '/config', '/git', '/agents', '/skills',
  '/schedule', '/fork', '/split', '/transfer', '/model', '/improve',
  '/refactor', '/plan', '/test', '/fix', '/poke', '/mode', '/agent',
  '/goal', '/todos', '/diff', '/undo',
] as const;

/** Handled in the frontend itself, never sent to the backend/model. */
export const GUI_LOCAL_SLASH_COMMANDS = ['/desktop'] as const;

export const MAINTAINER_SLASH_COMMANDS = [
  '/commit-push', '/commit-and-push', '/fast-release', '/cut-release',
  '/commit-push-release', '/remote-release',
] as const;

export function normalizeSlashName(name: string): string {
  const trimmed = name.trim().toLowerCase();
  return trimmed.startsWith('/') ? trimmed : `/${trimmed}`;
}

export function isMaintainerSlashCommand(name: string): boolean {
  return (MAINTAINER_SLASH_COMMANDS as readonly string[]).includes(normalizeSlashName(name));
}

/** True when typing this command in the GUI does something real:
 *  backend-implemented, GUI-local, or dynamically advertised by the
 *  backend (custom commands). Maintainer commands never qualify. */
export function isGuiSlashCommand(
  name: string,
  backendEntries: readonly SlashEntryLike[] = [],
): boolean {
  const normalized = normalizeSlashName(name);
  if (isMaintainerSlashCommand(normalized)) return false;
  if ((GUI_BACKEND_SLASH_COMMANDS as readonly string[]).includes(normalized)) return true;
  if ((GUI_LOCAL_SLASH_COMMANDS as readonly string[]).includes(normalized)) return true;
  return backendEntries.some(entry => normalizeSlashName(entry.name) === normalized);
}

/** Backend-advertised entries a surface does not already show statically
 *  (custom commands and backend commands without a curated row),
 *  deduplicated, maintainer commands filtered out. */
export function dynamicSlashEntries(
  backendEntries: readonly SlashEntryLike[],
  knownNames: Iterable<string>,
): Array<{ command: string; help: string; kind?: string }> {
  const known = new Set([...knownNames].map(normalizeSlashName));
  const out: Array<{ command: string; help: string; kind?: string }> = [];
  for (const entry of backendEntries) {
    const command = normalizeSlashName(entry.name);
    if (!/^\/[a-z][a-z0-9-]*$/.test(command)) continue;
    if (known.has(command) || isMaintainerSlashCommand(command)) continue;
    known.add(command);
    out.push({ command, help: entry.help?.trim() ?? '', kind: entry.kind });
  }
  return out;
}
