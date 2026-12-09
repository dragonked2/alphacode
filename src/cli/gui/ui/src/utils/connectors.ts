// Pure logic for the Connectors hub (Settings → Connectors): status
// presentation, env-editor state, argument splitting, draft validation and
// conversion, and the consent-card summary. No React or bridge imports, so
// the GUI test suite can exercise it directly.

import type { McpServerState } from '../services/bridge';

export type { McpServerState };

export type McpPillTone = 'success' | 'danger' | 'warning' | 'muted';

export interface McpStatusPresentation {
  /** Stable key the UI maps to a localised label. */
  key: 'connected' | 'connecting' | 'failed' | 'disabled' | 'blocked_project';
  tone: McpPillTone;
}

/** Map a server's recorded state to its status pill. `state` comes from
 * the backend status store; older backends may not send it, in which case
 * the legacy `connected` boolean is all we have. */
export function mcpStatusPresentation(
  state: McpServerState | undefined,
  connected: boolean | undefined,
): McpStatusPresentation {
  switch (state) {
    case 'connected':
      return { key: 'connected', tone: 'success' };
    case 'failed':
      return { key: 'failed', tone: 'danger' };
    case 'disabled':
      return { key: 'disabled', tone: 'muted' };
    case 'blocked_project':
      return { key: 'blocked_project', tone: 'warning' };
    case 'connecting':
      return { key: 'connecting', tone: 'muted' };
    default:
      return connected
        ? { key: 'connected', tone: 'success' }
        : { key: 'connecting', tone: 'muted' };
  }
}

// ---------------------------------------------------------------------------
// Environment editor
// ---------------------------------------------------------------------------

export type McpEnvMode = 'keep' | 'literal' | 'reference';

export interface McpEnvRow {
  key: string;
  mode: McpEnvMode;
  /** Literal value, or the referenced shell variable's name in
   * `reference` mode. Unused in `keep` mode: the stored value never
   * round-trips to the UI. */
  value: string;
}

export function emptyEnvRow(): McpEnvRow {
  return { key: '', mode: 'literal', value: '' };
}

/** Rows for editing an existing server: one `keep` row per stored key, so
 * the editor shows which variables exist without ever showing values. */
export function envRowsFromKeys(keys: string[] | undefined): McpEnvRow[] {
  return (keys ?? []).map(key => ({ key, mode: 'keep' as const, value: '' }));
}

export type EnvRowProblemKind = 'empty_key' | 'duplicate_key' | 'bad_reference_name';

export interface EnvRowProblem {
  index: number;
  problem: EnvRowProblemKind;
}

const REFERENCE_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

export function envRowProblems(rows: McpEnvRow[]): EnvRowProblem[] {
  const problems: EnvRowProblem[] = [];
  const seen = new Set<string>();
  rows.forEach((row, index) => {
    const key = row.key.trim();
    if (!key) {
      problems.push({ index, problem: 'empty_key' });
      return;
    }
    const folded = key.toLowerCase();
    if (seen.has(folded)) problems.push({ index, problem: 'duplicate_key' });
    seen.add(folded);
    if (row.mode === 'reference' && !REFERENCE_NAME.test(row.value.trim())) {
      problems.push({ index, problem: 'bad_reference_name' });
    }
  });
  return problems;
}

// ---------------------------------------------------------------------------
// Argument splitting (the form takes one line; the config stores an array)
// ---------------------------------------------------------------------------

/** Split a command-line-style string into argv, honouring single quotes,
 * double quotes, and backslash escapes. Lenient by design (it backs a
 * form field): an unterminated quote simply runs to the end. */
export function splitArgs(text: string): string[] {
  const args: string[] = [];
  let current = '';
  let hasCurrent = false;
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else if (ch === '\\' && quote === '"' && (text[i + 1] === '"' || text[i + 1] === '\\')) {
        current += text[++i];
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      hasCurrent = true;
    } else if (ch === '\\' && i + 1 < text.length) {
      current += text[++i];
      hasCurrent = true;
    } else if (/\s/.test(ch)) {
      if (hasCurrent || current) {
        args.push(current);
        current = '';
        hasCurrent = false;
      }
    } else {
      current += ch;
      hasCurrent = true;
    }
  }
  if (hasCurrent || current) args.push(current);
  return args;
}

/** Join argv back into one display line, quoting anything that needs it.
 * Used for the consent card's "exact command line" and the args preview. */
export function joinArgs(args: string[]): string {
  return args
    .map(arg => {
      if (arg === '') return '""';
      if (!/[\s"'\\]/.test(arg)) return arg;
      return `"${arg.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
    })
    .join(' ');
}

export function commandLinePreview(command: string, args: string[]): string {
  const head = command.trim();
  const tail = joinArgs(args);
  return tail ? `${head} ${tail}` : head;
}

// ---------------------------------------------------------------------------
// Draft validation + conversion (mirrors the backend's rules)
// ---------------------------------------------------------------------------

export interface McpServerFormInput {
  name: string;
  command: string;
  argsText: string;
  env: McpEnvRow[];
  shared: boolean;
  enabled: boolean;
}

export type DraftProblem =
  | 'name_required'
  | 'name_invalid'
  | 'command_required'
  | 'env_empty_key'
  | 'env_duplicate_key'
  | 'env_bad_reference_name';

/** Name rules mirror the backend: no whitespace, no `__` (tool names are
 * built as `mcp__<server>__<tool>`). */
export function isValidServerName(name: string): boolean {
  const trimmed = name.trim();
  return trimmed.length > 0 && !/\s/.test(trimmed) && !trimmed.includes('__');
}

export function draftProblems(input: McpServerFormInput, isNew: boolean): DraftProblem[] {
  const problems: DraftProblem[] = [];
  if (isNew) {
    if (!input.name.trim()) problems.push('name_required');
    else if (!isValidServerName(input.name)) problems.push('name_invalid');
  }
  if (!input.command.trim()) problems.push('command_required');
  for (const problem of envRowProblems(input.env)) {
    if (problem.problem === 'empty_key') problems.push('env_empty_key');
    if (problem.problem === 'duplicate_key') problems.push('env_duplicate_key');
    if (problem.problem === 'bad_reference_name') problems.push('env_bad_reference_name');
  }
  return [...new Set(problems)];
}

export interface McpServerDraftPayload {
  command: string;
  args: string[];
  env: { key: string; mode: McpEnvMode; value?: string }[];
  shared: boolean;
  enabled: boolean;
}

export function toServerDraft(input: McpServerFormInput): McpServerDraftPayload {
  return {
    command: input.command.trim(),
    args: splitArgs(input.argsText),
    env: input.env
      .filter(row => row.key.trim())
      .map(row => ({
        key: row.key.trim(),
        mode: row.mode,
        value: row.mode === 'keep' ? undefined : row.value,
      })),
    shared: input.shared,
    enabled: input.enabled,
  };
}

/** What the consent card shows before anything is saved: the exact command
 * line that will run, and the env keys (never values). */
export function consentSummary(input: McpServerFormInput): {
  commandLine: string;
  envKeys: string[];
} {
  return {
    commandLine: commandLinePreview(input.command, splitArgs(input.argsText)),
    envKeys: input.env.map(row => row.key.trim()).filter(Boolean),
  };
}
