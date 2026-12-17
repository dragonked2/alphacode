/**
 * Readable chat title resolution and prompt-derived fallbacks, kept free of
 * React so edge cases (folder-name placeholders, attachments, Arabic/English
 * prefixes, code fences) can be unit tested cleanly.
 */

export interface TitleMessageLike {
  role: string;
  content: string;
}

const UUID_TITLE_RE = /^(?:session_)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const GREETING_ONLY_RE =
  /^(?:hi|hello|hey|yo|test|ping|اهلا|أهلا|أهلاً|هلا|مرحبا|مرحباً|السلام عليكم|سلام|ازيك|ازيكم|عامل ايه|هاي|صباح الخير|مساء الخير)[!?.؟،\s]*$/i;

function workspaceBasename(workingDir?: string): string {
  return (workingDir || '').trim().replace(/[\\/]+$/, '').split(/[\\/]/).filter(Boolean).pop() || '';
}

export function fallbackShortChatTitle(id: string, workingDir?: string): string {
  const folder = workspaceBasename(workingDir);
  if (!id || id === '__companion__') {
    return folder ? `${folder} · New Chat` : 'New Conversation';
  }
  const rawUuid = id.replace(/^session_/i, '');
  const isUuid = UUID_TITLE_RE.test(rawUuid);
  const shortId = isUuid ? rawUuid.slice(0, 8) : id;
  if (folder) return `${folder} · ${shortId}`;
  return isUuid ? `Chat · ${shortId}` : shortId || 'New Conversation';
}

export function isPlaceholderChatTitle(
  title: string | undefined,
  id: string,
  workingDir?: string,
): boolean {
  const trimmed = (title || '').trim();
  const folder = workspaceBasename(workingDir);
  if (
    !trimmed ||
    trimmed === id ||
    trimmed === 'New Conversation' ||
    trimmed === 'AlphaCode Companion' ||
    trimmed === 'AlphaCode chat' ||
    trimmed === 'AlphaCode Chat' ||
    trimmed === 'New Chat' ||
    trimmed === 'Conversation' ||
    trimmed === 'Saved Chat' ||
    trimmed === 'Untitled' ||
    trimmed.startsWith('Workspace: ') ||
    trimmed.includes('__companion__') ||
    UUID_TITLE_RE.test(trimmed) ||
    trimmed === fallbackShortChatTitle(id, workingDir) ||
    trimmed === fallbackShortChatTitle(id) ||
    (folder && trimmed.toLowerCase() === folder.toLowerCase())
  ) {
    return true;
  }
  if (/^(?:.+ · )?(?:New Chat|AlphaCode Chat|New Conversation)$/i.test(trimmed)) {
    return true;
  }
  const rawUuid = id.replace(/^session_/i, '');
  if (UUID_TITLE_RE.test(rawUuid)) {
    const shortId = rawUuid.slice(0, 8);
    if (trimmed === `Chat · ${shortId}` || trimmed.endsWith(` · ${shortId}`)) {
      return true;
    }
  }
  return false;
}

function isSkippablePromptLine(line: string): boolean {
  return (
    !line ||
    line.startsWith('```') ||
    line.startsWith('<system-reminder>') ||
    line.startsWith('<session-context>') ||
    line.startsWith('<attached_file') ||
    line.startsWith('</attached_file') ||
    line.startsWith('[Attached') ||
    /^[-_=*]{3,}$/.test(line)
  );
}

export function smartTitleFromPrompt(raw: string): string | undefined {
  const trimmed = (raw || '').trim();
  if (!trimmed) return undefined;

  let insideCodeFence = false;
  let candidate: string | undefined;
  for (const rawLine of trimmed.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith('```')) {
      insideCodeFence = !insideCodeFence;
      continue;
    }
    if (insideCodeFence || isSkippablePromptLine(line)) continue;
    candidate = line;
    break;
  }
  if (!candidate) return undefined;

  let compact = candidate.replace(/\s+/g, ' ');
  compact = compact.replace(/^[#>*•\-–—]+\s*/, '').trim();
  compact = compact
    .replace(
      /^(?:من فضلك |لو سمحت |ممكن تساعدني في |ممكن تساعدني |ممكن تشرحلي |ممكن تشرح لي |ممكن تعمل |ممكن |عاوزك |عايزك |عاوز اعرف |عايز اعرف |عاوز |عايز |اريد |أريد |محتاج |please help me with |please help me |please can you |please could you |please |help me with |help me |can you please |can you help me |can you |could you please |could you |would you |i want you to |i want to |i need you to |i need to )/i,
      '',
    )
    .trim();
  compact = compact.replace(/^["'`“”«»]+|["'`“”«»]+$/g, '').trim();
  compact = compact.replace(/[?؟!.,،:;]+$/g, '').trim();
  if (compact.length < 2) return undefined;

  const maxChars = 44;
  if (compact.length <= maxChars) return compact;
  const slice = compact.slice(0, maxChars);
  const lastSpace = slice.lastIndexOf(' ');
  if (lastSpace >= 14) {
    return `${slice.slice(0, lastSpace)}…`;
  }
  return `${slice}…`;
}

export function extractTitleFromMessages(messages: readonly TitleMessageLike[]): string | undefined {
  let greeting: string | undefined;
  for (const m of messages) {
    if (m.role !== 'user') continue;
    const title = smartTitleFromPrompt(m.content || '');
    if (!title) continue;
    if (!GREETING_ONLY_RE.test(title)) return title;
    greeting ??= title;
  }
  return greeting;
}

export function resolveReadableChatTitle(opts: {
  backendTitle?: string;
  existingTitle?: string;
  messages?: readonly TitleMessageLike[];
  id: string;
  workingDir?: string;
}): string {
  if (opts.backendTitle && !isPlaceholderChatTitle(opts.backendTitle, opts.id, opts.workingDir)) {
    return opts.backendTitle.trim();
  }
  if (opts.existingTitle && !isPlaceholderChatTitle(opts.existingTitle, opts.id, opts.workingDir)) {
    return opts.existingTitle.trim();
  }
  const msgTitle = opts.messages ? extractTitleFromMessages(opts.messages) : undefined;
  if (msgTitle) return msgTitle;
  return fallbackShortChatTitle(opts.id, opts.workingDir);
}
