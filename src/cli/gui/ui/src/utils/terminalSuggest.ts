/** Suggestions for the Terminal prompt: commands (history, built-ins, slash commands) and folders. */

export type SuggestionKind = 'history' | 'builtin' | 'slash' | 'common' | 'folder';

export interface Suggestion {
  id: string;
  kind: SuggestionKind;
  label: string;
  detail?: string;
  /** The full prompt text to put in the input when this suggestion is accepted. */
  insert: string;
}

export interface SlashCommandInfo {
  name: string;
  help?: string;
}

export const BUILTIN_HINTS: Array<{ name: string; detail: string; insert: string }> = [
  { name: 'cd', detail: 'Change directory', insert: 'cd ' },
  { name: 'open', detail: 'Open a folder as the workspace', insert: 'open ' },
  { name: 'pwd', detail: 'Print the current directory', insert: 'pwd' },
  { name: 'clear', detail: 'Clear the screen', insert: 'clear' },
  { name: 'exit', detail: 'Back to Chat', insert: 'exit' },
  { name: 'help', detail: 'List terminal commands', insert: 'help' },
];

const COMMON_COMMANDS = [
  'git status',
  'git diff',
  'git log --oneline -20',
  'git branch',
  'git pull',
  'npm run build',
  'npm test',
  'cargo check',
  'cargo build',
  'cargo test',
  'ls',
  'dir',
];

const MAX_COMMAND_SUGGESTIONS = 6;
const MAX_FOLDER_SUGGESTIONS = 8;
const commandHistoryIndex = new WeakMap<string[], Array<{ command: string; lower: string }>>();
const folderEntryIndex = new WeakMap<string[], Array<{ name: string; lower: string }>>();

function indexedCommandHistory(history: string[]): Array<{ command: string; lower: string }> {
  const cached = commandHistoryIndex.get(history);
  if (cached) return cached;
  const indexed = history.map(command => ({ command, lower: command.toLowerCase() }));
  commandHistoryIndex.set(history, indexed);
  return indexed;
}

function indexedFolderEntries(entries: string[]): Array<{ name: string; lower: string }> {
  const cached = folderEntryIndex.get(entries);
  if (cached) return cached;
  const indexed = entries
    .map(name => ({ name, lower: name.toLowerCase() }))
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
  folderEntryIndex.set(entries, indexed);
  return indexed;
}

export interface CommandContext {
  /** Previously run commands, oldest first. */
  history: string[];
  slash: SlashCommandInfo[];
}

export function commandSuggestions(input: string, ctx: CommandContext): Suggestion[] {
  const q = input.trimStart();
  if (!q) return [];
  const lower = q.toLowerCase();
  const out: Suggestion[] = [];
  const seen = new Set<string>([q]);
  const push = (s: Suggestion) => {
    if (out.length >= MAX_COMMAND_SUGGESTIONS || seen.has(s.insert)) return;
    seen.add(s.insert);
    out.push(s);
  };

  const history = indexedCommandHistory(ctx.history);
  for (let i = history.length - 1; i >= 0; i--) {
    const { command, lower: commandLower } = history[i];
    if (commandLower.startsWith(lower)) {
      push({ id: `h:${command}`, kind: 'history', label: command, detail: 'Recent', insert: command });
    }
  }
  if (!/\s/.test(q)) {
    for (const b of BUILTIN_HINTS) {
      if (b.name.startsWith(lower)) push({ id: `b:${b.name}`, kind: 'builtin', label: b.name, detail: b.detail, insert: b.insert });
    }
  }
  if (q.startsWith('/')) {
    for (const c of ctx.slash) {
      const name = `/${c.name.replace(/^\//, '')}`;
      if (name.toLowerCase().startsWith(lower)) push({ id: `s:${name}`, kind: 'slash', label: name, detail: c.help, insert: name });
    }
  }
  for (const c of COMMON_COMMANDS) {
    if (c.startsWith(lower)) push({ id: `c:${c}`, kind: 'common', label: c, insert: c });
  }
  return out;
}

export interface PathContext {
  /** The command word as typed, e.g. `cd`. */
  head: string;
  /** Opening quote character, if the path started with one. */
  quote: string;
  /** Everything up to and including the last separator, as typed (may be empty). */
  dirPart: string;
  /** The name fragment being typed after the last separator. */
  partial: string;
}

/** Parse `cd <path>` / `open <path>` input into the folder being browsed and the fragment typed so far. */
export function pathContext(input: string): PathContext | null {
  const m = /^(cd|chdir|sl|set-location|open|openfolder)\s+(.*)$/i.exec(input.trimStart());
  if (!m) return null;
  let arg = m[2];
  let quote = '';
  if (arg.startsWith('"') || arg.startsWith("'")) {
    quote = arg[0];
    arg = arg.slice(1);
    if (arg.includes(quote)) return null; // the path is already closed
  }
  if (arg.startsWith('/d ') || arg.startsWith('/D ')) arg = arg.slice(3);
  const cut = Math.max(arg.lastIndexOf('/'), arg.lastIndexOf('\\'));
  return { head: m[1], quote, dirPart: arg.slice(0, cut + 1), partial: arg.slice(cut + 1) };
}

/** Which separator to use when completing: whatever the user typed, else the platform's. */
export function separatorFor(ctx: PathContext, windows: boolean): string {
  if (ctx.dirPart.includes('\\')) return '\\';
  if (ctx.dirPart.includes('/')) return '/';
  return windows ? '\\' : '/';
}

export function folderSuggestions(ctx: PathContext, entries: string[], windows: boolean): Suggestion[] {
  const partial = ctx.partial.toLowerCase();
  const showHidden = ctx.partial.startsWith('.');
  const sep = separatorFor(ctx, windows);
  const matches: string[] = [];
  for (const { name, lower } of indexedFolderEntries(entries)) {
    if (!lower.startsWith(partial) || (!showHidden && name.startsWith('.'))) continue;
    matches.push(name);
    if (matches.length === MAX_FOLDER_SUGGESTIONS) break;
  }
  return matches.map(name => {
    const path = `${ctx.dirPart}${name}${sep}`;
    // Spaces need quotes; the closing quote is left off so the user can keep descending.
    const needsQuote = ctx.quote !== '' || /\s/.test(path);
    const quote = ctx.quote || '"';
    return {
      id: `f:${path}`,
      kind: 'folder' as const,
      label: `${name}${sep}`,
      insert: `${ctx.head} ${needsQuote ? quote : ''}${path}`,
    };
  });
}

/** A script that lists the sub-folder names of `dirPart` (relative to the working directory). */
export function listDirScript(dirPart: string, windows: boolean): string {
  const target = dirPart || '.';
  if (windows) {
    const t = target.replace(/'/g, "''");
    return (
      `$t='${t}'; ` +
      `if ($t -eq '~' -or $t.StartsWith('~/') -or $t.StartsWith('~\\')) { $t = Join-Path $HOME $t.Substring(1).TrimStart('/','\\') }; ` +
      `Get-ChildItem -LiteralPath $t -Directory -Force -Name -ErrorAction Stop | Select-Object -First 300`
    );
  }
  const t = target.replace(/'/g, "'\\''");
  return `t='${t}'; case "$t" in "~"|"~/"*) t="$HOME\${t#\\~}";; esac; cd -- "$t" && ls -1Ap | grep '/$' | sed 's#/$##' | head -300`;
}
