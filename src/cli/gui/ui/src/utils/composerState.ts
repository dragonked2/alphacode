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

export interface PromptPart {
  name: string;
  /** Exact UTF-8 byte length of a text part's payload; unused for images. */
  bytes: number;
  kind: 'text' | 'image' | 'restored-image';
}

/** Byte length of the composed prompt, computed from its parts so a huge
 *  text attachment never has to be joined and re-encoded on every
 *  keystroke just to measure it. Mirrors the send-time assembly:
 *  `Attachment "<name>"\n<text>` per text attachment and
 *  `Image attachment "<name>"` per image (restored images contribute
 *  nothing), joined with blank lines behind the trimmed draft. */
export function composedPromptBytes(draft: string, parts: PromptPart[]): number {
  const segments: number[] = [];
  const trimmed = draft.trim();
  if (trimmed) segments.push(utf8ByteLength(trimmed));
  for (const part of parts) {
    if (part.kind === 'text') {
      segments.push(utf8ByteLength(`Attachment ${JSON.stringify(part.name)}\n`) + part.bytes);
    } else if (part.kind === 'image') {
      segments.push(utf8ByteLength(`Image attachment ${JSON.stringify(part.name)}`));
    }
  }
  if (!segments.length) return 0;
  return segments.reduce((sum, n) => sum + n, 0) + (segments.length - 1) * 2;
}
