/** Pure helpers that turn a tool call's arguments into what the chat shows (todo lists, edit diffs, file labels). */

export type TodoStatus = 'pending' | 'in_progress' | 'completed' | 'cancelled';

export interface TodoItem {
  id: string;
  content: string;
  status: TodoStatus;
  priority?: string;
  group?: string;
}

export interface TodoListView {
  items: TodoItem[];
  done: number;
  total: number;
}

/** Saved paths are user deliverables only for tools whose purpose is to create
 *  a file or image. Patch targets and internal screenshots also emit save
 *  markers, but those are workspace activity unless the assistant hands them
 *  off explicitly in its response. */
export function savedItemPaths(result: string | undefined, toolName: string | undefined): string[] {
  // `write` is also the normal source-editing tool, so a successful save is
  // workspace activity rather than proof that the assistant is handing a file
  // to the user. Explicit assistant handoffs are captured from the reply text.
  if ((toolName ?? '').toLowerCase() !== 'image_generation') return [];
  const paths = new Set<string>();
  for (const line of (result ?? '').split(/\r?\n/)) {
    const match = line.match(/^Saved image: (.+)$/);
    const path = match?.[1]?.trim();
    if (path && !/^https?:\/\//i.test(path) && !path.split(/[\\/]/).includes('..')) paths.add(path);
  }
  return [...paths];
}

/** Paths an assistant turn says it touched in tool input or output. */
export function toolTouchedFilePaths(args: Record<string, unknown> | undefined, result: string | undefined): string[] {
  const paths = new Set<string>();
  const extensions = /\.(?:html?|tsx?|jsx?|css|js|json|svg|png|jpe?g|webp|pdf|md|txt|zip)$/i;
  const add = (value: unknown) => {
    if (typeof value !== 'string') return;
    const path = value.trim().replace(/^['"`]|['"`,;:]+$/g, '');
    if (extensions.test(path) && !path.split(/[\\/]/).includes('..')) paths.add(path);
  };
  const visit = (value: unknown, key = '') => {
    if (typeof value === 'string') {
      if (/^(?:path|file|filename|target|destination)$/i.test(key)) add(value);
      return;
    }
    if (Array.isArray(value)) { value.forEach(item => visit(item, key)); return; }
    if (value && typeof value === 'object') Object.entries(value).forEach(([childKey, child]) => visit(child, childKey));
  };
  visit(args);
  for (const match of (result ?? '').matchAll(/\b(?:wrote|created|saved|updated|generated|exported)\s+(?:file\s+)?[`"']?((?:[A-Za-z]:[\\/]|\.\.?[\\/]|[/\\])?[\w.-]+(?:[\\/][\w.-]+)*\.(?:html?|tsx?|jsx?|css|js|json|svg|png|jpe?g|webp|pdf|md|txt|zip))\b/gi)) {
    add(match[1]);
  }
  return [...paths];
}

/** Filesystem images rendered as assistant outputs are user-facing artifacts.
 *  Inline pixels and remote URLs have no local file for the shelf to preserve. */
export function assistantImageArtifactPaths(images: readonly string[] | undefined): string[] {
  if (!images?.length) return [];
  const paths = new Map<string, string>();
  for (const image of images) {
    const path = image.trim();
    if (!path || /^(?:data:image\/|https?:\/\/|blob:)/i.test(path) || path.split(/[\\/]/).includes('..')) continue;
    // Let the workspace-aware artifact identity layer decide whether case is
    // significant; this helper only normalizes separator variants.
    const key = path.replace(/\\/g, '/');
    if (!paths.has(key)) paths.set(key, path);
  }
  return [...paths.values()];
}

/** Paths explicitly presented by the assistant as deliverables. File links
 *  need a handoff cue; ordinary references to workspace files are not output. */
export function deliverablePathsFromText(text: string | undefined): string[] {
  const paths = new Set<string>();
  const source = text ?? '';
  const proseWords = new Set(['a', 'an', 'and', 'are', 'for', 'here', 'it', 'me', 'my', 'the', 'this', 'to', 'you', 'your']);
  const add = (raw: string, allowBareName = false) => {
    let path = raw.trim().replace(/^<|>$/g, '').replace(/[),.;]+$/, '');
    if (path.startsWith('#workspace-file:')) path = path.slice('#workspace-file:'.length);
    if (/^https?:\/\//i.test(path) || !path) return;
    // A prose capture can stop after the final letter before a colon ("Files:").
    // Do not treat the resulting drive-like fragment as a deliverable path.
    if (/^[a-z]:$/i.test(path)) return;
    try { path = decodeURIComponent(path); } catch { /* Keep the literal path if it has invalid encoding. */ }
    const bareName = path.toLowerCase();
    if (proseWords.has(bareName) || path.split(/[\\/]/).includes('..')) return;
    if (/^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/') ||
      /(^|[/\\])(?:reports?|artifacts?)[/\\][^/\\]+|\.(?:md|markdown|rst|txt|html?|pdf|png|jpe?g|gif|webp|avif|bmp|svg|json|csv|tsv|xml|ya?ml|toml|zip|gz|tgz|tar|7z|rar|bz2|xz|zst|xlsx?|xlsm|xltx|xltm|docx?|docm|dotx|dotm|pptx?|pptm|potx|potm|ppsx|ppsm|odt|ods|odp)$/i.test(path) || (allowBareName && !/[\r\n]/.test(path))) {
      paths.add(path);
    }
  };
  const arabicHandoffCue = /(?:تم\s+(?:إنشاء|حفظ|تصدير|إرفاق|توليد|تجهيز)|(?:أنشأت|حفظت|صدّرت|أرفقت|ولّدت)|(?:إليك|تفضل|تحميل|تنزيل|تصدير|مرفق|تقرير|صورة|مستند|ملف))/i;
  const handoffLabel = /\b(?:download|open|view|preview|deliverable|output|artifact|report|image|document|file)\b/i;
  const handoffAction = /\b(?:download(?:ed)?|open(?:ed)?|view(?:ed)?|preview(?:ed)?|attach(?:ed)?|sav(?:e|ed)|creat(?:e|ed)|generat(?:e|ed)|export(?:ed)?|deliver(?:ed)?|provid(?:e|ed)|here(?:'s| is| are))\b/i;
  const introducedHandoffList = (index: number): boolean => {
    const lineStart = source.lastIndexOf('\n', Math.max(0, index - 1)) + 1;
    const lineEnd = source.indexOf('\n', index);
    const line = source.slice(lineStart, lineEnd === -1 ? source.length : lineEnd);
    if (!/^\s*(?:[-*+]|\d+[.)])\s+/.test(line)) return false;
    const previousLines = source.slice(0, lineStart).split(/\r?\n/);
    while (previousLines.length && !previousLines.at(-1)?.trim()) previousLines.pop();
    while (previousLines.length && /^\s*(?:[-*+]|\d+[.)])\s+/.test(previousLines.at(-1)!)) previousLines.pop();
    while (previousLines.length && !previousLines.at(-1)?.trim()) previousLines.pop();
    const intro = previousLines.at(-1)?.trim() ?? '';
    return /[:：]\s*$/.test(intro) && (handoffAction.test(intro) || arabicHandoffCue.test(intro));
  };
  for (const match of source.matchAll(/(!?)\[([^\]]+)\]\(([^)]+)\)/g)) {
    const [, image, label, target] = match;
    const prefix = source.slice(0, match.index);
    const suffix = source.slice(match.index! + match[0].length);
    const sentenceBreaks = [...prefix.matchAll(/[.!?;](?=\s+[A-Z])/g)].map(match => match.index!);
    const sentenceStart = Math.max(prefix.lastIndexOf('\n'), ...sentenceBreaks);
    const sentenceEnd = [suffix.indexOf('\n'), suffix.indexOf('.'), suffix.indexOf('!'), suffix.indexOf('?'), suffix.indexOf(';')]
      .filter(index => index >= 0).reduce((end, index) => Math.min(end, index), suffix.length);
    const nearbyText = `${prefix.slice(sentenceStart + 1)} ${suffix.slice(0, sentenceEnd)}`;
    if (image || handoffLabel.test(label) || handoffAction.test(nearbyText) || arabicHandoffCue.test(label) || arabicHandoffCue.test(nearbyText) || introducedHandoffList(match.index!)) add(target, true);
  }
  // Inline paths can contain spaces. Keep them whole when the assistant uses
  // an unmistakable delivery phrase, while ignoring ordinary code references
  // elsewhere in the sentence (for example, a file updated during the work).
  const inlineCodeRanges: Array<[number, number]> = [];
  for (const match of source.matchAll(/`([^`\r\n]+)`/g)) {
    inlineCodeRanges.push([match.index!, match.index! + match[0].length]);
    const prefix = source.slice(0, match.index);
    const suffix = source.slice(match.index! + match[0].length);
    const sentenceBreaks = [...prefix.matchAll(/[.!?;](?=\s+[A-Z])/g)].map(match => match.index!);
    const sentenceStart = Math.max(prefix.lastIndexOf('\n'), ...sentenceBreaks);
    const sentenceEnd = [suffix.indexOf('\n'), suffix.indexOf('.'), suffix.indexOf('!'), suffix.indexOf('?'), suffix.indexOf(';')]
      .filter(index => index >= 0).reduce((end, index) => Math.min(end, index), suffix.length);
    const before = prefix.slice(sentenceStart + 1).replace(/\b(?:then|while|but)\b[^,;]*,?\s*$/i, '');
    const context = `${before} ${suffix.slice(0, sentenceEnd)}`;
    const explicitSave = !/\bor\s+open\b/i.test(before) && (/\b(?:saved|attached|exported|downloaded|delivered|provided)\b|\bdownload\b/i.test(before) || arabicHandoffCue.test(before));
    const explicitFileCreation = /\b(?:created|generated|wrote)\s+(?:(?:the|a|an|your)\s+)?(?:file|image|report|artifact|document|deliverable|output)\b/i.test(before);
    const explicitOffer = /\bhere(?:'s| is| are)\s+(?:(?:the|a|an|your)\s+)?(?:file|image|report|artifact|document|deliverable|output)\b/i.test(before)
      || /\bfor you\b/i.test(context);
    if (explicitSave || explicitFileCreation || explicitOffer || introducedHandoffList(match.index!)) add(match[1], true);
  }
  for (const match of source.matchAll(/\b(saved|created|generated|wrote|attached|exported|download(?:ed)?|delivered|provided)\s+(?:(?:the|a|an|your)\s+)?(?:(file|image|report|artifact|document|deliverable|output)\s*)?(?:to|at|as|:)?\s*[`"']?([^\s`"'<>()[\]]+)/gi)) {
    const pathStart = match.index! + match[0].lastIndexOf(match[3]);
    if (inlineCodeRanges.some(([start, end]) => pathStart >= start && pathStart < end)) continue;
    const verb = match[1].toLowerCase();
    const hasExplicitObject = Boolean(match[2]);
    add(match[3], hasExplicitObject || /^(?:saved|attached|exported|downloaded|delivered|provided)$/.test(verb));
  }
  for (const match of source.matchAll(/\bhere(?:'s| is| are)\s+(?:(?:the|a|an|your)\s+)?(?:file|image|report|artifact|document|deliverable|output)\s*(?:for you\s*)?[:,]?\s*[`"']?([^\s`"'<>()[\]]+)/gi)) add(match[1], true);
  for (const match of source.matchAll(/(?:تم\s+(?:إنشاء|حفظ|تصدير|إرفاق|توليد|تجهيز)\s+(?:(?:الملف|الصورة|التقرير|المستند|المخرج)\s*)?|(?:أنشأت|حفظت|صدّرت|أرفقت|ولّدت)\s+(?:(?:الملف|الصورة|التقرير|المستند|المخرج)\s*)?|(?:إليك|تفضل)\s+(?:(?:الملف|الصورة|التقرير|المستند|المخرج)\s*)?)\s*(?:في|إلى|هنا)?\s*[:：]?\s*[`"']?([^\s`"'<>()[\]]+)/giu)) add(match[1], true);
  const sourcePosition = (path: string): number => {
    const direct = source.indexOf(path);
    if (direct >= 0) return direct;
    const encoded = source.indexOf(encodeURI(path));
    return encoded >= 0 ? encoded : Number.MAX_SAFE_INTEGER;
  };
  return [...paths].sort((left, right) => sourcePosition(left) - sourcePosition(right));
}

function normalizeStatus(raw: unknown): TodoStatus {
  const value = String(raw ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_');
  if (['completed', 'complete', 'done', 'finished'].includes(value)) return 'completed';
  if (['in_progress', 'running', 'working', 'active', 'doing'].includes(value)) return 'in_progress';
  if (['cancelled', 'canceled', 'skipped', 'dropped'].includes(value)) return 'cancelled';
  return 'pending';
}

/** Structured todos from the call's arguments; falls back to the checkbox-style lines of the result text. */
export function todoItems(
  args: Record<string, unknown> | undefined,
  result: string | undefined,
  options?: { limit?: number },
): TodoItem[] {
  const limit = options?.limit;
  const fromArgs = args?.todos;
  if (Array.isArray(fromArgs) && fromArgs.length > 0) {
    const items: TodoItem[] = [];
    for (let i = 0; i < fromArgs.length && (limit === undefined || items.length < limit); i++) {
      const raw = fromArgs[i];
      if (typeof raw !== 'object' || raw === null) continue;
      const item = raw as Record<string, unknown>;
      const content = String(item.content ?? item.title ?? item.text ?? '').trim();
      if (!content) continue;
      const group = typeof item.group === 'string' ? item.group.trim() : '';
      items.push({
        id: String(item.id ?? i + 1),
        content,
        status: normalizeStatus(item.status),
        priority: typeof item.priority === 'string' ? item.priority.toLowerCase() : undefined,
        group: group || undefined,
      });
    }
    return items;
  }
  const items: TodoItem[] = [];
  let index = 0;
  const text = result ?? '';
  let start = 0;
  while (start <= text.length) {
    const end = text.indexOf('\n', start);
    const stop = end < 0 ? text.length : end;
    const rawLine = text.slice(start, stop);
    start = end < 0 ? text.length + 1 : end + 1;
    const line = rawLine.trim();
    if (!line) continue;
    const done = /\[(?:✓|x|done|completed)\]|✓/i.test(line);
    const doing = /\[(?:⏳|in[_ -]?progress)\]|▶/i.test(line);
    const content = line
      .replace(/^[-*•]\s*/, '')
      .replace(/\[(?:✓|x|done|completed|⏳|in[_ -]?progress| )\]/gi, '')
      .replace(/[✓▶]/g, '')
      .trim();
    if (!content) continue;
    index++;
    items.push({ id: String(index), content, status: (done ? 'completed' : doing ? 'in_progress' : 'pending') as TodoStatus });
    if (limit !== undefined && items.length >= limit) break;
  }
  return items;
}

/** Build a bounded todo display and full progress totals in one source pass. */
export function todoListView(
  args: Record<string, unknown> | undefined,
  result: string | undefined,
  displayLimit: number,
): TodoListView {
  const items: TodoItem[] = [];
  let done = 0;
  let total = 0;
  const add = (item: TodoItem) => {
    if (item.status !== 'cancelled') {
      total++;
      if (item.status === 'completed') done++;
    }
    if (items.length < displayLimit) items.push(item);
  };
  const fromArgs = args?.todos;
  if (Array.isArray(fromArgs) && fromArgs.length > 0) {
    for (let i = 0; i < fromArgs.length; i++) {
      const raw = fromArgs[i];
      if (typeof raw !== 'object' || raw === null) continue;
      const item = raw as Record<string, unknown>;
      const content = String(item.content ?? item.title ?? item.text ?? '').trim();
      if (!content) continue;
      const group = typeof item.group === 'string' ? item.group.trim() : '';
      add({
        id: String(item.id ?? i + 1),
        content,
        status: normalizeStatus(item.status),
        priority: typeof item.priority === 'string' ? item.priority.toLowerCase() : undefined,
        group: group || undefined,
      });
    }
  } else {
    const text = result ?? '';
    let start = 0;
    let index = 0;
    while (start <= text.length) {
      const end = text.indexOf('\n', start);
      const stop = end < 0 ? text.length : end;
      const line = text.slice(start, stop).trim();
      start = end < 0 ? text.length + 1 : end + 1;
      if (!line) continue;
      const isDone = /\[(?:✓|x|done|completed)\]|✓/i.test(line);
      const isDoing = /\[(?:⏳|in[_ -]?progress)\]|▶/i.test(line);
      const content = line
        .replace(/^[-*•]\s*/, '')
        .replace(/\[(?:✓|x|done|completed|⏳|in[_ -]?progress| )\]/gi, '')
        .replace(/[✓▶]/g, '')
        .trim();
      if (!content) continue;
      index++;
      add({ id: String(index), content, status: (isDone ? 'completed' : isDoing ? 'in_progress' : 'pending') as TodoStatus });
    }
  }
  return { items, done, total };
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
  const characters = oneLine[Symbol.iterator]();
  let prefix = '';
  for (let index = 0; index < SUMMARY_LIMIT; index++) {
    const next = characters.next();
    if (next.done) return oneLine;
    if (index < SUMMARY_LIMIT - 1) prefix += next.value;
  }
  return characters.next().done ? oneLine : `${prefix}…`;
}

function firstString(args: Record<string, unknown> | undefined, keys: string[]): string {
  for (const key of keys) {
    const v = args?.[key];
    if (typeof v === 'string' && v.trim()) return v;
  }
  return '';
}

function countLines(text: string): number {
  if (!text) return 0;
  let lines = 1;
  for (let index = 0; index < text.length; index++) {
    if (text.charCodeAt(index) === 10) lines++;
  }
  return lines;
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
    const count = countLines(body);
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
