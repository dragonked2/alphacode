/** Pure helpers that turn a tool call's arguments into what the chat shows (todo lists, edit diffs, file labels). */

export type TodoStatus = 'pending' | 'in_progress' | 'completed' | 'cancelled';

export interface TodoItem {
  id: string;
  content: string;
  status: TodoStatus;
  priority?: string;
  group?: string;
}

/** Saved paths are derived from successful output, never from requested inputs. */
export function savedItemPaths(result: string | undefined): string[] {
  const paths = new Set<string>();
  for (const line of (result ?? '').split(/\r?\n/)) {
    const match = line.match(/^Saved (?:file|image|screenshot): (.+)$/);
    const path = match?.[1]?.trim();
    if (path && (/^\//.test(path) || /^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path))) paths.add(path);
  }
  return [...paths];
}

function normalizeStatus(raw: unknown): TodoStatus {
  const value = String(raw ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_');
  if (['completed', 'complete', 'done', 'finished'].includes(value)) return 'completed';
  if (['in_progress', 'running', 'working', 'active', 'doing'].includes(value)) return 'in_progress';
  if (['cancelled', 'canceled', 'skipped', 'dropped'].includes(value)) return 'cancelled';
  return 'pending';
}

/** Structured todos from the call's arguments; falls back to the checkbox-style lines of the result text. */
export function todoItems(args: Record<string, unknown> | undefined, result: string | undefined): TodoItem[] {
  const fromArgs = args?.todos;
  if (Array.isArray(fromArgs) && fromArgs.length > 0) {
    return fromArgs
      .filter((t): t is Record<string, unknown> => typeof t === 'object' && t !== null)
      .map((t, i) => ({
        id: String(t.id ?? i + 1),
        content: String(t.content ?? t.title ?? t.text ?? '').trim(),
        status: normalizeStatus(t.status),
        priority: typeof t.priority === 'string' ? t.priority.toLowerCase() : undefined,
        group: typeof t.group === 'string' && t.group.trim() ? t.group.trim() : undefined,
      }))
      .filter(t => t.content.length > 0);
  }
  return (result ?? '')
    .split(/\r?\n/)
    .map(l => l.trim())
    .filter(Boolean)
    .map((line, i) => {
      const done = /\[(?:✓|x|done|completed)\]|✓/i.test(line);
      const doing = /\[(?:⏳|in[_ -]?progress)\]|▶/i.test(line);
      const content = line
        .replace(/^[-*•]\s*/, '')
        .replace(/\[(?:✓|x|done|completed|⏳|in[_ -]?progress| )\]/gi, '')
        .replace(/[✓▶]/g, '')
        .trim();
      return { id: String(i + 1), content, status: (done ? 'completed' : doing ? 'in_progress' : 'pending') as TodoStatus };
    })
    .filter(t => t.content.length > 0);
}

export function todoProgress(items: TodoItem[]): { done: number; total: number } {
  let done = 0;
  let total = 0;
  for (const item of items) {
    if (item.status === 'cancelled') continue;
    total++;
    if (item.status === 'completed') done++;
  }
  return { done, total };
}

export interface DiffRow {
  kind: 'add' | 'del' | 'sep';
  text: string;
}

export interface EditView {
  rows: DiffRow[];
  added: number;
  removed: number;
}

function lines(text: string): string[] {
  if (text === '') return [];
  const parts = text.replace(/\r\n/g, '\n').split('\n');
  if (parts[parts.length - 1] === '') parts.pop();
  return parts;
}

/** The before/after of an `edit` or `multiedit` call as diff rows; null when the arguments carry no edit. */
export function editView(args: Record<string, unknown> | undefined): EditView | null {
  if (!args) return null;
  const pairs: Array<{ from: string; to: string }> = [];
  if (typeof args.old_string === 'string' || typeof args.new_string === 'string') {
    pairs.push({ from: String(args.old_string ?? ''), to: String(args.new_string ?? '') });
  }
  if (Array.isArray(args.edits)) {
    for (const e of args.edits) {
      if (e && typeof e === 'object') {
        const r = e as Record<string, unknown>;
        pairs.push({ from: String(r.old_string ?? ''), to: String(r.new_string ?? '') });
      }
    }
  }
  if (pairs.length === 0) return null;
  const rows: DiffRow[] = [];
  let added = 0;
  let removed = 0;
  pairs.forEach((pair, index) => {
    if (index > 0) rows.push({ kind: 'sep', text: '' });
    for (const text of lines(pair.from)) {
      rows.push({ kind: 'del', text });
      removed++;
    }
    for (const text of lines(pair.to)) {
      rows.push({ kind: 'add', text });
      added++;
    }
  });
  return { rows, added, removed };
}

export function fileLabel(args: Record<string, unknown> | undefined): { dir: string; name: string; full: string } {
  const raw = String(args?.file_path ?? args?.path ?? args?.file ?? args?.target ?? '').trim();
  if (!raw) return { dir: '', name: 'file', full: '' };
  const cut = Math.max(raw.lastIndexOf('/'), raw.lastIndexOf('\\'));
  return { dir: cut >= 0 ? raw.slice(0, cut + 1) : '', name: cut >= 0 ? raw.slice(cut + 1) : raw, full: raw };
}

export type CodeAction = 'read' | 'write' | 'edit' | 'patch';

export function codeAction(toolName: string): CodeAction {
  const n = toolName.toLowerCase();
  if (n === 'read') return 'read';
  if (n === 'write') return 'write';
  if (n === 'edit' || n === 'multiedit') return 'edit';
  return 'patch';
}

export interface ToolSummary {
  /** The one thing that says what the call did: a file, a command, a pattern, a URL. */
  text: string;
  /** A short outcome, such as +3 −1 or 7 lines. */
  meta?: string;
}

/** Preserve recovery instructions separately from a short, readable failure. */
export function toolFailure(result: string | undefined): { reason: string; hint: string } {
  const text = (result ?? '').replace(/\r\n/g, '\n').trim();
  const hintStart = text.indexOf('\n\nHint:');
  const body = hintStart >= 0 ? text.slice(0, hintStart) : text;
  const reason = body.split(/\r?\n/).find(line => line.trim())?.trim()
    .replace(/^error:\s*/i, '')
    .replace(/^\[eval-error:\s*[^\]]+\]\s*/i, '')
    .replace(/^Browser bridge action '[^']+' failed:\s*(?:Error:\s*)?/i, '')
    .replace(/^(?:Firefox script evaluation failed|Evaluate error):\s*/i, '') ?? '';
  return { reason, hint: hintStart >= 0 ? text.slice(hintStart + '\n\nHint:'.length).trim() : '' };
}

const SUMMARY_LIMIT = 90;

function clip(value: string): string {
  const oneLine = value.replace(/\s+/g, ' ').trim();
  return oneLine.length > SUMMARY_LIMIT ? `${oneLine.slice(0, SUMMARY_LIMIT - 1)}…` : oneLine;
}

function firstString(args: Record<string, unknown> | undefined, keys: string[]): string {
  for (const key of keys) {
    const v = args?.[key];
    if (typeof v === 'string' && v.trim()) return v;
  }
  return '';
}

/** A single readable line for a collapsed tool call, so tools never need a card to be understood. */
export function toolSummary(name: string, args: Record<string, unknown> | undefined, result: string | undefined): ToolSummary {
  const n = name.toLowerCase();
  const action = codeAction(n);
  if (n === 'browser') {
    const actionName = firstString(args, ['action']).replaceAll('_', ' ');
    const target = firstString(args, ['url', 'selector']);
    const tabId = args?.tab_id;
    return {
      text: clip([actionName, target].filter(Boolean).join(' · ')),
      meta: typeof tabId === 'number' || typeof tabId === 'string' ? `tab ${clip(String(tabId))}` : undefined,
    };
  }
  if (['read', 'write', 'edit', 'multiedit', 'patch', 'apply_patch'].includes(n)) {
    const file = fileLabel(args);
    if (action === 'edit') {
      const v = editView(args);
      return { text: file.name, meta: v ? `+${v.added} −${v.removed}` : undefined };
    }
    const body = action === 'write' ? String(args?.content ?? '') : String(result ?? '');
    const count = body === '' ? 0 : body.replace(/\r\n/g, '\n').split('\n').length;
    return { text: file.name, meta: count > 0 ? `${count} ${count === 1 ? 'line' : 'lines'}` : undefined };
  }
  if (['bash', 'terminal', 'sh', 'cmd', 'exec'].includes(n)) {
    return { text: clip(firstString(args, ['command', 'cmd', 'script'])) };
  }
  if (['todo', 'plan'].includes(n)) {
    const items = todoItems(args, result);
    const { done, total } = todoProgress(items);
    return { text: total > 0 ? `${done}/${total}` : '' };
  }
  if (n === 'ls') {
    const tail = (result ?? '').split(/\r?\n/).map(l => l.trim()).filter(Boolean).pop() ?? '';
    return { text: clip(firstString(args, ['path', 'dir', 'directory'])), meta: /\d+\s+files?/i.test(tail) && tail.length < 48 ? tail : undefined };
  }
  return { text: clip(firstString(args, ['pattern', 'query', 'url', 'path', 'file_path', 'command', 'target', 'domain', 'prompt', 'input'])) };
}

/** Parse only complete, ordered batch results. Output can itself contain
 * header-like lines, so ambiguous or partial logs stay in the raw viewer. */
export function batchResult(text: string | undefined) {
  if (!text) return null;
  text = text.replace(/^\[tool timing: [^\]\r\n]*\][ \t]*(?:\r?\n)?/, '');
  const footer = /\nCompleted: (\d+) succeeded, (\d+) failed\s*$/.exec(text);
  if (!footer) return null;
  const succeeded = Number(footer[1]);
  const failed = Number(footer[2]);
  const count = succeeded + failed;
  if (count < 1 || count > 20) return null;
  const headers = /^--- \[(\d+)\] ([^\r\n]+) ---\r?\n/gm;
  const rows: { index: number; name: string; content: string; failed: boolean }[] = [];
  let previousEnd = 0;
  let failures = 0;
  for (const match of text.matchAll(headers)) {
    if (rows.length >= count || Number(match[1]) !== rows.length + 1) return null;
    if (!rows.length && match.index !== 0) return null;
    if (rows.length) rows[rows.length - 1].content = text.slice(previousEnd, match.index).trimEnd();
    previousEnd = match.index! + match[0].length;
    const error = failed > 0 && text.startsWith('Error:', previousEnd);
    if (error) failures++;
    rows.push({ index: rows.length + 1, name: match[2], content: '', failed: error });
  }
  if (rows.length !== count || failures !== failed || previousEnd > footer.index) return null;
  rows[rows.length - 1].content = text.slice(previousEnd, footer.index).trimEnd();
  return { rows, succeeded, failed };
}

export function batchRowLabel(args: Record<string, unknown>, index: number): string {
  const calls = args.tool_calls;
  if (!Array.isArray(calls)) return '';
  const call = calls[index - 1];
  if (!call || typeof call !== 'object') return '';
  const params = call.parameters ?? call.arguments ?? call.input ?? call.args ?? call;
  for (const field of [call.intent, params?.intent, params?.file_path, params?.path, params?.command]) {
    if (typeof field !== 'string') continue;
    const label = field.slice(0, 160).split(/\r?\n/, 1)[0].trim();
    if (label) return label;
  }
  return '';
}
