// Composer behaviour shared by the component and its tests: the primary
// button's state, the large-paste fold, and the prompt size gate.

/** Prompt ceiling in UTF-8 bytes — the same submit limit the CLI uses
 *  (3 MiB), so content the CLI accepts is never rejected here. */
export const PROMPT_BYTE_LIMIT = 3 * 1024 * 1024;

/** Pastes longer than this are folded into a pasted-content attachment
 *  instead of landing in the editable draft. This mirrors the CLI, whose
 *  composer holds only a compact `[pasted content]` placeholder while the
 *  payload is stored aside and expanded at send time. Keeping large text
 *  out of the controlled textarea (and out of the persisted draft, which
 *  is re-serialized on a debounce) is what keeps the composer responsive:
 *  a multi-hundred-KB draft otherwise re-renders, re-encodes and re-saves
 *  on every keystroke, which reads as the whole GUI lagging and makes
 *  even deleting the paste feel broken. */
export const PASTE_FOLD_MIN_CHARS = 2000;

export function shouldFoldPaste(text: string): boolean {
  return text.length > PASTE_FOLD_MIN_CHARS;
}

export type ComposerPrimaryAction = 'send' | 'queue' | 'stop';

/** The composer's primary action:
 *  - idle → Send;
 *  - a turn is running and the draft is empty → Stop;
 *  - a turn is running and the user has typed something → Queue: the
 *    message is steered into the running turn (Stop stays available as
 *    the secondary control, so cancelling is never blocked by a draft). */
export function composerPrimaryAction(
  isStreaming: boolean,
  hasDraft: boolean,
): ComposerPrimaryAction {
  if (!isStreaming) return 'send';
  return hasDraft ? 'queue' : 'stop';
}

const encoder = new TextEncoder();

export function utf8ByteLength(text: string): number {
  return encoder.encode(text).length;
}

/** CAD formats the `cad_inspect` tool parses. The composer accepts these
 *  by extension (their MIME types are unreliable — a `.dxf` may report as
 *  text, an `.stl` as nothing at all), so classification is name-based,
 *  never type-based. */
export const CAD_EXTENSIONS = ['dxf', 'ifc', 'stl', 'obj', 'svg'];

/** `accept` attribute entries for the CAD group of the file picker. */
export const CAD_FILE_TYPES = CAD_EXTENSIONS.map(ext => `.${ext}`).join(',');

/** Binary upload ceiling. CAD inspection enforces the same cap; document
 *  files use this limit to bound disk and bridge use. */
export const CAD_BYTE_LIMIT = 64 * 1024 * 1024;

/** Raw bytes per upload chunk. Base64 inflates this to ~5.3 MiB on the
 *  wire, comfortably under the bridge WebSocket's frame/message limits;
 *  the daemon enforces the same chunk size for non-final chunks, so this
 *  value is part of the protocol and must match `UPLOAD_CHUNK_BYTES` in
 *  the daemon's upload handler. */
export const CAD_UPLOAD_CHUNK_BYTES = 4 * 1024 * 1024;

export function isCadFileName(name: string): boolean {
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return false;
  return CAD_EXTENSIONS.includes(name.slice(dot + 1).toLowerCase());
}

/** Number of upload chunks for a CAD file of `size` bytes (0 when empty;
 *  empty CAD files are rejected before upload). */
export function cadChunkCount(size: number): number {
  if (size <= 0) return 0;
  return Math.ceil(size / CAD_UPLOAD_CHUNK_BYTES);
}

function archiveSourceLine(source?: string): string {
  return source ? `Extracted from archive: ${JSON.stringify(source)}\n` : '';
}

/** The prompt reference a saved CAD attachment contributes. The file's
 *  bytes never enter the prompt — the agent is pointed at the path and
 *  reads the model with `cad_inspect`. `buildPrompt` emits this string
 *  verbatim and `composedPromptBytes` measures it, so the two can never
 *  drift apart. */
export function cadAttachmentReference(name: string, path: string, bytes: number, archiveSource?: string): string {
  return (
    `CAD attachment ${JSON.stringify(name)}\n` +
    archiveSourceLine(archiveSource) +
    `Saved at: ${path}\n` +
    `Size: ${bytes} bytes. The file was saved to disk, not inlined in this prompt. ` +
    `Inspect it with the cad_inspect tool at that path.`
  );
}

/** A binary document is saved byte-for-byte and referenced by path for the
 *  agent's file tools; its contents stay out of the prompt. */
export function documentAttachmentReference(name: string, path: string, bytes: number, archiveSource?: string, archiveOmitted?: number): string {
  const extension = name.split('.').pop()?.toLowerCase();
  const preservedArchive = ['zip', 'tar', 'gz', 'tgz', '7z', 'rar', 'bz2', 'xz', 'zst'].includes(extension ?? '');
  const archiveNote = preservedArchive
    ? ' The original archive is available intact. A readable text preview may also be included above, but it can omit files that exceed the prompt budget or cannot be decoded as text. Use the attached archive when those files are needed. Check whether a suitable extractor is available before attempting to inspect or extract it. If extraction is possible, use a new dedicated folder so existing workspace files are not overwritten. If the archive requires a password, ask the user; do not guess. Otherwise tell the user that this format cannot be unpacked in the current environment.'
    : '';
  const readInstruction = preservedArchive
    ? ''
    : ' Use the read tool for text and modern Office/OpenDocument files; try it for PDFs, and if this build lacks PDF extraction, explain that limitation. Follow the tool continuation when returned. Do not treat binary file bytes as plain text.';
  return (
    `${archiveNote ? 'Archive' : 'File'} attachment ${JSON.stringify(name)}\n` +
    archiveSourceLine(archiveSource) +
    `Saved at: ${path}\n` +
    `Size: ${bytes} bytes. The original file was saved without changing its bytes.` +
    (preservedArchive && archiveOmitted ? ` Text files not included in the readable bundle: ${archiveOmitted}.` : '') +
    `${archiveNote}${readInstruction}`
  );
}

export interface PromptPart {
  name: string;
  /** Exact UTF-8 byte length of a text part's payload; unused for images.
   *  For CAD parts this is the file's byte size, used only inside the
   *  reference text — the prompt itself carries just the reference. */
  bytes: number;
  kind: 'text' | 'image' | 'restored-image' | 'cad' | 'document';
  /** Saved-on-disk path for CAD and document parts. */
  path?: string;
  /** Original archive name for extracted file parts. */
  archiveSource?: string;
  /** Text entries omitted or unreadable in a preserved archive fallback. */
  archiveOmitted?: number;
}

/** Byte length of the composed prompt, computed from its parts so a huge
 *  text attachment never has to be joined and re-encoded on every
 *  keystroke just to measure it. Mirrors the send-time assembly:
 *  `Attachment "<name>"\n[archive origin]\n<text>` per text attachment,
 *  `Image attachment "<name>"` per image (restored images contribute
 *  nothing), and the fixed reference string per saved CAD/document, joined
 *  with blank lines behind the trimmed draft. */
export function composedPromptBytes(draft: string, parts: PromptPart[]): number {
  const segments: number[] = [];
  const trimmed = draft.trim();
  if (trimmed) segments.push(utf8ByteLength(trimmed));
  for (const part of parts) {
    if (part.kind === 'text') {
      segments.push(utf8ByteLength(`Attachment ${JSON.stringify(part.name)}\n${archiveSourceLine(part.archiveSource)}`) + part.bytes);
    } else if (part.kind === 'image') {
      segments.push(utf8ByteLength(`Image attachment ${JSON.stringify(part.name)}`));
    } else if (part.kind === 'cad') {
      segments.push(utf8ByteLength(cadAttachmentReference(part.name, part.path ?? '', part.bytes, part.archiveSource)));
    } else if (part.kind === 'document') {
      segments.push(utf8ByteLength(documentAttachmentReference(part.name, part.path ?? '', part.bytes, part.archiveSource, part.archiveOmitted)));
    }
  }
  if (!segments.length) return 0;
  return segments.reduce((sum, n) => sum + n, 0) + (segments.length - 1) * 2;
}
