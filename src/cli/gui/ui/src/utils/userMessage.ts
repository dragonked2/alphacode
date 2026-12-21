/** Split a sent prompt back into what the user wrote and the attachments the composer appended to it. */

export interface SentAttachment {
  kind: 'text' | 'image' | 'cad' | 'document';
  name: string;
  /** Inlined file content (text attachments only). */
  text?: string;
  lines?: number;
  bytes?: number;
  /** Persisted desktop path for files that were uploaded byte-for-byte. */
  path?: string;
  /** Original archive for extracted binary files. */
  archiveSource?: string;
  /** Text entries the readable archive bundle could not include. */
  archiveOmitted?: number;
}

export interface SplitUserMessage {
  prose: string;
  files: SentAttachment[];
}

// The composer appends text/image markers or a saved-on-disk CAD/document reference,
// each as its own paragraph after the user's text (see Composer.buildPrompt).
const MARKER = /(?:^|\n\n)(Attachment|Image attachment|CAD attachment|File attachment) ("(?:[^"\\]|\\.)*")(?=\n|$)/g;

function parseName(quoted: string): string {
  try {
    const value: unknown = JSON.parse(quoted);
    return typeof value === 'string' && value ? value : 'file';
  } catch {
    return quoted.slice(1, -1) || 'file';
  }
}

function parseArchiveSource(body: string): string | undefined {
  const match = /^Extracted from archive: (.+)$/m.exec(body);
  if (!match) return undefined;
  const encodedSource = match[1].trim();
  try {
    const decoded: unknown = JSON.parse(encodedSource);
    return typeof decoded === 'string' && decoded ? decoded : encodedSource;
  } catch {
    // Keep older unquoted archive-origin references readable.
    return encodedSource || undefined;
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
      const path = /^Saved at:\s*(.+)$/m.exec(body)?.[1]?.trim();
      const archiveSource = parseArchiveSource(body);
      files.push({ kind: 'cad', name, bytes: size ? Number(size[1]) : undefined, path, ...(archiveSource ? { archiveSource } : {}) });
    } else if (match[1] === 'File attachment') {
      const size = /Size:\s*(\d+)\s*bytes/.exec(body);
      const path = /^Saved at:\s*(.+)$/m.exec(body)?.[1]?.trim();
      const archiveSource = parseArchiveSource(body);
      const omitted = /Text files not included in the readable bundle:\s*(\d+)/i.exec(body);
      files.push({
        kind: 'document', name, bytes: size ? Number(size[1]) : undefined, path,
        ...(archiveSource ? { archiveSource } : {}),
        ...(omitted ? { archiveOmitted: Number(omitted[1]) } : {}),
      });
    } else {
      const archiveOrigin = /^Extracted from archive: (.+)\n/.exec(body);
      const archiveSource = archiveOrigin ? parseArchiveSource(body) : undefined;
      const text = archiveOrigin ? body.slice(archiveOrigin[0].length) : body;
      files.push({ kind: 'text', name, text, lines: text === '' ? 0 : text.split('\n').length, ...(archiveSource ? { archiveSource } : {}) });
    }
  });
  return { prose: content.slice(0, first).trim(), files };
}

/** Whether a message is long enough to start collapsed. */
export function isLongMessage(text: string, maxLines = 12, maxChars = 900): boolean {
  return text.length > maxChars || text.split('\n').length > maxLines;
}
