/** Split a sent prompt back into what the user wrote and the attachments the composer appended to it. */

export interface SentAttachment {
  kind: 'text' | 'image' | 'cad';
  name: string;
  /** Inlined file content (text attachments only). */
  text?: string;
  lines?: number;
  bytes?: number;
}

export interface SplitUserMessage {
  prose: string;
  files: SentAttachment[];
}

// The composer appends `Attachment "name"\n<content>`, `Image attachment "name"` and a CAD reference,
// each as its own paragraph after the user's text (see Composer.buildPrompt).
const MARKER = /(?:^|\n\n)(Attachment|Image attachment|CAD attachment) ("(?:[^"\\]|\\.)*")(?=\n|$)/g;

function parseName(quoted: string): string {
  try {
    const value: unknown = JSON.parse(quoted);
    return typeof value === 'string' && value ? value : 'file';
  } catch {
    return quoted.slice(1, -1) || 'file';
  }
}

export function splitUserMessage(content: string): SplitUserMessage {
  const matches = Array.from(content.matchAll(MARKER));
  if (matches.length === 0) return { prose: content.trim(), files: [] };
  const first = matches[0].index ?? 0;
  const files: SentAttachment[] = [];
  matches.forEach((match, i) => {
    const start = (match.index ?? 0) + match[0].length;
    const end = i + 1 < matches.length ? (matches[i + 1].index ?? content.length) : content.length;
    const body = content.slice(start, end).replace(/^\n/, '').replace(/\s+$/, '');
    const name = parseName(match[2]);
    if (match[1] === 'Image attachment') {
      files.push({ kind: 'image', name });
    } else if (match[1] === 'CAD attachment') {
      const size = /Size:\s*(\d+)\s*bytes/.exec(body);
      files.push({ kind: 'cad', name, bytes: size ? Number(size[1]) : undefined });
    } else {
      files.push({ kind: 'text', name, text: body, lines: body === '' ? 0 : body.split('\n').length });
    }
  });
  return { prose: content.slice(0, first).trim(), files };
}

/** Whether a message is long enough to start collapsed. */
export function isLongMessage(text: string, maxLines = 12, maxChars = 900): boolean {
  return text.length > maxChars || text.split('\n').length > maxLines;
}
