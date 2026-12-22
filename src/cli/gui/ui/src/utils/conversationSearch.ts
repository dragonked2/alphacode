interface SearchMessage {
  id: string;
  content: string;
}

/** Derive selection in the same render as results, avoiding a stale hit before
 * an effect resets the cursor. Empty result sets always have index zero. */
export function searchMatchIndex(selection: { query: string; index: number; messageId?: string }, query: string, matchIds: readonly string[]): number {
  if (selection.query !== query) return 0;
  if (selection.messageId) {
    const current = matchIds.indexOf(selection.messageId);
    if (current >= 0) return current;
  }
  return matchIds.length ? Math.max(0, Math.min(selection.index, matchIds.length - 1)) : 0;
}

const SEARCH_CACHE_UNITS = 4 * 1024 * 1024;

/** Retain lowercase text only while search is active. Streaming invalidates
 * only the changed messages, rather than normalizing the entire history. */
export class ConversationSearch {
  private cache = new Map<string, { content: string; lower?: string; query: string; hit: boolean; seen: number }>();
  private generation = 0;
  private matches: string[] = [];

  /** Drop the retained lowercase text and results (search closed). */
  clear(): void {
    this.cache.clear();
    if (this.matches.length) this.matches = [];
  }

  find(messages: readonly SearchMessage[], query: string): string[] {
    const needle = query.trim().toLowerCase();
    // Empty query is the normal streaming state: never scan the history
    // for it, and keep returning the same empty array identity.
    if (!needle) {
      this.clear();
      return this.matches;
    }
    const next: string[] = [];
    const generation = ++this.generation;
    let remaining = SEARCH_CACHE_UNITS;
    // Spend the bounded lowercase cache on the newest messages first.
    // The live reply changes most often, while old hit flags stay cached.
    for (let index = messages.length - 1; index >= 0; index--) {
      const message = messages[index];
      let entry = this.cache.get(message.id);
      if (!entry || entry.content !== message.content) {
        entry = { content: message.content, query: '', hit: false, seen: generation };
        this.cache.set(message.id, entry);
      }
      entry.seen = generation;
      if (entry.query !== needle) {
        entry.query = needle;
        const lower = entry.lower ?? message.content.toLowerCase();
        entry.hit = lower.includes(needle);
        if (lower.length <= remaining) entry.lower = lower;
      }
      // Keep hit flags even for very large messages. Streaming a new
      // answer must not rescan older file bodies on every delta.
      if (entry.lower !== undefined) {
        if (entry.lower.length > remaining) delete entry.lower;
        else remaining -= entry.lower.length;
      }
      if (entry.hit) next.push(message.id);
    }
    next.reverse();
    if (this.cache.size > messages.length) {
      for (const [id, entry] of this.cache) {
        if (entry.seen !== generation) this.cache.delete(id);
      }
    }
    // Stable membership keeps navigation effects from restarting on each token.
    if (next.length !== this.matches.length || next.some((id, index) => id !== this.matches[index])) {
      this.matches = next;
    }
    return this.matches;
  }
}

export const HISTORY_PAGE = 100;

export interface HistoryRange {
  start: number;
  /** An open end includes new arrivals while reading the live page. */
  end: number | null;
}

export function historyRange(total: number, target = total - 1): HistoryRange {
  const start = Math.max(0, Math.min(total - HISTORY_PAGE, target - Math.floor(HISTORY_PAGE / 2)));
  const end = start + HISTORY_PAGE;
  return { start, end: end >= total ? null : end };
}

/** Locate the prompt preceding the first visible reply without mapping
 *  every historical turn on each stream delta. */
export function promptsForPage<T extends { role: string; content: string; images?: readonly string[]; delivery?: string }>(
  messages: readonly T[], start: number, end: number,
): Array<T | undefined> {
  // Undelivered steers are visible in the transcript but were never
  // part of the model input. Results use page-relative indices.
  const isPrompt = (item: T) => item.role === 'user' && !item.delivery &&
    (item.images?.length || item.content.trim());
  let previous: T | undefined;
  for (let i = start - 1; i >= 0; i--) {
    if (isPrompt(messages[i])) {
      previous = messages[i];
      break;
    }
  }
  const result: Array<T | undefined> = [];
  for (let i = start; i < end; i++) {
    result.push(previous);
    if (isPrompt(messages[i])) previous = messages[i];
  }
  return result;
}

/** Mark one literal hit per code block. Offsets must refer to the original
 * source, even when case conversion changes the length of a character. */
export function firstCodeHit(source: string, query?: string) {
  const needle = query?.trim();
  if (!needle) return null;
  const fold = (value: string) => value.toLocaleLowerCase('und').normalize('NFD');
  const foldedNeedle = fold(needle);
  let foldedSource = '';
  const sourceOffsets: number[] = [];
  const segments = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
  for (const { segment, index: offset } of segments.segment(source)) {
    const folded = fold(segment);
    const sourceEnd = offset + segment.length;
    for (let index = 0; index < folded.length; index++) sourceOffsets.push(offset, sourceEnd);
    foldedSource += folded;
  }
  const index = foldedSource.indexOf(foldedNeedle);
  if (index < 0) return null;
  const start = sourceOffsets[index];
  const end = sourceOffsets[(index + foldedNeedle.length - 1) * 2 + 1];
  return { start: sourceOffsets[index * 2], end };
}
