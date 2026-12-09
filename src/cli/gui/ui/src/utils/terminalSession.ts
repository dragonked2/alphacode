/** Shell-session helpers for the Terminal screen: built-in commands and portable directory resolution. */

export type TerminalBuiltin =
  | { kind: 'cd'; arg: string }
  | { kind: 'pwd' }
  | { kind: 'exit' }
  | { kind: 'open'; arg: string }
  | { kind: 'help' };

/** Split a line into words, honouring single and double quotes. */
function words(line: string): string[] {
  const out: string[] = [];
  // The third alternative accepts a quote that was never closed, which folder completion leaves open.
  const re = /"([^"]*)"|'([^']*)'|"([^"]*)$|(\S+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(line)) !== null) out.push(m[1] ?? m[2] ?? m[3] ?? m[4] ?? '');
  return out;
}

/** Recognise the commands the terminal handles itself because a one-shot process can't (cd, exit, ...). */
export function parseBuiltin(line: string): TerminalBuiltin | null {
  const parts = words(line.trim());
  const head = (parts[0] ?? '').toLowerCase();
  if (!head) return null;
  let rest = parts.slice(1);
  if (head === 'cd' || head === 'chdir' || head === 'sl' || head === 'set-location') {
    // cmd.exe's `cd /d X` and PowerShell's `-LiteralPath`/`-Path` flags just mean "go to X".
    rest = rest.filter(w => !/^\/d$/i.test(w) && !/^-(literal)?path$/i.test(w));
    // An unquoted path with spaces ("cd my folder") is treated as one path, like cmd.exe does.
    if (rest.length > 1 && !line.includes('"') && !line.includes("'")) return { kind: 'cd', arg: rest.join(' ') };
    return { kind: 'cd', arg: rest[0] ?? '~' };
  }
  if (rest.length === 0 && head === 'pwd') return { kind: 'pwd' };
  if (rest.length === 0 && (head === 'exit' || head === 'quit' || head === 'logout')) return { kind: 'exit' };
  if (head === 'open' || head === 'openfolder') return { kind: 'open', arg: rest.join(' ') || '.' };
  if (rest.length === 0 && head === 'help') return { kind: 'help' };
  return null;
}

export function isWindowsPath(path: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(path) || path.startsWith('\\\\');
}

/**
 * A script that resolves `target` against the current directory and prints the absolute result, or
 * fails when it is not an existing directory. Run it with the session's directory as the working dir.
 */
export function resolveDirScript(target: string, windows: boolean): string {
  if (windows) {
    const t = target.replace(/'/g, "''");
    return (
      `$t='${t}'; ` +
      `if ($t -eq '~' -or $t.StartsWith('~/') -or $t.StartsWith('~\\')) { $t = Join-Path $HOME $t.Substring(1).TrimStart('/','\\') }; ` +
      `Set-Location -LiteralPath $t -ErrorAction Stop; (Get-Location).ProviderPath`
    );
  }
  const t = target.replace(/'/g, "'\\''");
  return `t='${t}'; case "$t" in "~"|"~/"*) t="$HOME\${t#\\~}";; esac; cd -- "$t" && pwd -P`;
}

/** Last non-empty line of the resolver's output, which is the resolved directory. */
export function lastLine(output: string): string {
  const lines = output
    .split(/\r?\n/)
    .map(l => l.trim())
    .filter(Boolean);
  return lines[lines.length - 1] ?? '';
}

export function folderName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '');
  return trimmed.split(/[\\/]/).pop() || trimmed || 'workspace';
}
