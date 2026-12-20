// Merging a server transcript payload into the messages a chat already
// shows, without destroying fuller local state.
//
// The server transcript is a window, not the whole record: it carries at
// most the last 40 history messages, each truncated to 4000 characters,
// and for a chat reactivated from the background it is read from whatever
// the backend can reach at that moment (a busy engine can lag far behind
// the live session). The messages accumulated locally from the stream are
// complete and untruncated, so a payload must never blindly replace them
// — that replacement is what made a live chat "lose" its history and its
// in-flight turn when the user navigated away and came back.
//
// Rules:
// - An empty payload carries no information (it is also what a failed
//   transcript read produces); local messages stand.
// - Payload messages are matched against local completed messages in
//   order, by role and content (a payload copy may be a truncated prefix
//   of the local one). Matched pairs keep the LOCAL object, so unchanged
//   rows keep their identity and full text.
// - Payload messages with no local match are history the client missed
//   (completed while the chat was in the background) and are inserted at
//   their in-order position.
// - Local messages with no payload match are kept: they are older than
//   the server window, local-only echoes, queued steering entries, or the
//   in-flight prompt.
// - If NO payload message matches any local message while the server's
//   total history count is no larger than the local completed count, the
//   history was replaced (cleared or rewound): the payload is the record
//   and takes over. (A mere count difference proves nothing — local-only
//   messages like discarded steers and command echoes are not in the
//   server history at all.)
// - A streaming bubble survives the merge, unless the payload already
//   carries its completed twin (same non-empty content), in which case
//   the bubble is retired in favour of the completed message.
// - When nothing changes, the original array is returned so callers can
//   skip the re-render entirely.

export interface MergeableMessage {
  id: string;
  role: 'user' | 'assistant';
  content: string;
  isStreaming?: boolean;
  delivery?: 'queued' | 'discarded';
}

export interface TranscriptWindow<T extends MergeableMessage> {
  messageCount: number;
  messages: T[];
}

function payloadMatchesLocal<T extends MergeableMessage>(payload: T, local: T): boolean {
  if (payload.role !== local.role || local.delivery === 'discarded') return false;
  if (payload.content === local.content) return true;
  // The server truncates each message; its copy is a prefix of the full
  // local text. Empty payload content only matches empty local content
  // (handled above) — never everything via startsWith('').
  return payload.content.length > 0 && local.content.startsWith(payload.content);
}

/** The bridge emits immutable replacements of the current tail row for each
 * live update. Steering and reconnect events can still update older rows. */
export function messageIndex(messages: readonly MergeableMessage[], id: string): number {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].id === id) return i;
  }
  return -1;
}

/** Preserve both the chat and the outer array when a snapshot was a no-op. */
export function updateChat<T extends { id: string }>(
  chats: T[], id: string, update: (chat: T) => T, fallbackId?: string,
): T[] {
  let i = chats.findIndex(chat => chat.id === id);
  if (i < 0 && fallbackId) i = chats.findIndex(chat => chat.id === fallbackId);
  if (i < 0) return chats;
  const next = update(chats[i]);
  if (next === chats[i]) return chats;
  const result = chats.slice();
  result[i] = next;
  return result;
}

/** A fully matched window cannot insert anything, even for repeated prompts.
 * Keep the full reconciliation path when a stream might need to move, or a
 * completed twin might retire it. This also avoids a table on a stale window
 * that overlaps local-only messages (such as queued steers). */
function unchangedWindow<T extends MergeableMessage>(existing: T[], incoming: T[]): boolean {
  if (incoming.length > existing.length) return false;
  const tail = existing[existing.length - 1];
  const stream = tail?.isStreaming ? tail : undefined;
  let next = incoming.length - 1;
  for (let i = existing.length - (stream ? 2 : 1); i >= 0; --i) {
    const local = existing[i];
    if (local.isStreaming) return false;
    if (stream && (stream.id === local.id ||
      (stream.content.length && local.role === 'assistant' && stream.content === local.content))) return false;
    if (next >= 0 && payloadMatchesLocal(incoming[next], local)) next--;
  }
  return next < 0;
}

export function mergeTranscriptMessages<T extends MergeableMessage>(
  existing: T[],
  payload: TranscriptWindow<T>,
): T[] {
  if (payload.messages.length === 0) return existing;
  // A repeated ID is an update to the same row, not a second React key.
  // Distinct IDs with the same words are still separate messages.
  const snapshot = new Map<string, T>();
  for (const message of payload.messages) snapshot.set(message.id, message);
  const incoming = snapshot.size === payload.messages.length ? payload.messages : [...snapshot.values()];
  if (existing.length === 0) return incoming.slice();

  // The usual live update repeats the same tail while the current reply
  // grows. Compare just the window and leave any live bubbles in place.
  // This runs before the whole-window check so a matching tail never reads
  // (or materializes) older history.
  let tail = existing.length;
  let matched = incoming.length;
  while (tail && matched) {
    const local = existing[--tail];
    if (local.isStreaming || local.delivery === 'discarded') continue;
    if (!payloadMatchesLocal(incoming[matched - 1], local)) break;
    matched--;
  }
  if (!matched) return existing;
  if (unchangedWindow(existing, incoming)) return existing;

  const completed: T[] = [];
  const streaming: T[] = [];
  const localOnly: T[] = [];
  let completedHistoryCount = 0;
  for (const message of existing) {
    if (message.isStreaming) {
      streaming.push(message);
    } else {
      completed.push(message);
      if (message.delivery) localOnly.push(message);
      else completedHistoryCount++;
    }
  }

  // Align the payload against the local completed list by longest
  // common subsequence over the match predicate. Only one score row is
  // needed. For reconstruction, a match always goes diagonally; otherwise
  // one bit records whether to consume the payload or the local message.
  // With a 40-row window that costs eight bytes per local row. Partition
  // the decision tape into ~1 MiB blocks so no single history-sized matrix
  // allocation is required. Scores are not capped at the window size.
  //
  // The walk emits local objects for matched pairs (full text, stable identity),
  // inserts unmatched payload messages at their in-order position, and
  // keeps unmatched local messages where they are.
  const localCount = completed.length;
  const payloadCount = incoming.length;
  const scores = new Uint32Array(payloadCount + 1);
  const wordsPerRow = Math.ceil(payloadCount / 32);
  const rowsPerBlock = Math.max(1, Math.floor(262144 / wordsPerRow));
  const choices = Array.from({ length: Math.ceil(localCount / rowsPerBlock) }, (_, block) =>
    new Uint32Array(Math.min(rowsPerBlock, localCount - block * rowsPerBlock) * wordsPerRow),
  );
  for (let i = localCount - 1; i >= 0; i--) {
    const block = choices[Math.floor(i / rowsPerBlock)];
    const row = (i % rowsPerBlock) * wordsPerRow;
    let diagonal = 0;
    for (let j = payloadCount - 1; j >= 0; j--) {
      const below = scores[j];
      if (payloadMatchesLocal(incoming[j], completed[i])) {
        scores[j] = diagonal + 1;
      } else if (scores[j + 1] >= below) {
        // A tie consumes the payload first, keeping repeated text in order.
        // The exception is a discarded local follow-up: it must stay before
        // the delivered prompt that superseded it, so consume the local row.
        if (scores[j + 1] === below && completed[i].delivery === 'discarded') {
          diagonal = below;
          continue;
        }
        scores[j] = scores[j + 1];
        block[row + (j >>> 5)] |= 1 << (j & 31);
      }
      diagonal = below;
    }
  }

  // Nothing in the payload matches anything local and the server history
  // is no longer than the local one: the history was replaced (cleared
  // or rewound), so the payload is the whole record now. Streaming
  // bubbles still survive below.
  if (
    scores[0] === 0 &&
    completed.length > 0 &&
    payload.messageCount <= completedHistoryCount
  ) {
    return finishMerge([...incoming, ...localOnly], streaming, incoming[payloadCount - 1]);
  }

  const merged: T[] = [];
  const insertedAt = new Map<string, number>();
  let i = 0;
  let j = 0;
  while (i < localCount && j < payloadCount) {
    const block = choices[Math.floor(i / rowsPerBlock)];
    const row = (i % rowsPerBlock) * wordsPerRow;
    if (payloadMatchesLocal(incoming[j], completed[i])) {
      merged.push(completed[i]);
      i++;
      j++;
    } else if (block[row + (j >>> 5)] & (1 << (j & 31))) {
      insertedAt.set(incoming[j].id, merged.length);
      merged.push(incoming[j]);
      j++;
    } else {
      merged.push(completed[i]);
      i++;
    }
  }
  while (i < localCount) merged.push(completed[i++]);
  // Only a newly appended answer can finish a live bubble. Earlier
  // answers with identical text (e.g. "Done") belong to older prompts.
  const newTail = j < payloadCount ? incoming[payloadCount - 1] : undefined;
  while (j < payloadCount) {
    insertedAt.set(incoming[j].id, merged.length);
    merged.push(incoming[j++]);
  }

  // A corrected snapshot row can have a new body under an existing stable
  // ID. Prefer that row only if it was actually inserted, never replacing
  // a matched full local message with a truncated server copy.
  // Identify the insertion by position; a reordered snapshot might reuse
  // the very same object as the superseded local row.
  const unique = insertedAt.size
    ? merged.filter((message, index) => (insertedAt.get(message.id) ?? index) === index)
    : merged;
  return finishMerge(unique, streaming, newTail, existing);
}

function finishMerge<T extends MergeableMessage>(
  merged: T[],
  streaming: T[],
  newTail: T | undefined,
  original?: T[],
): T[] {
  let retired = false;
  for (const bubble of streaming) {
    // Retire only for the newly appended answer, and never for an older
    // reply that merely shares its text (e.g. two "Done" answers).
    if (!retired && newTail?.role === 'assistant' && !newTail.isStreaming &&
        bubble.content.length > 0 && bubble.content === newTail.content) {
      retired = true;
      continue;
    }
    // A payload row carrying the same stable ID is the bubble's completed
    // twin, even when the text was corrected (or truncated) server-side.
    if (merged.some(message => message.id === bubble.id)) continue;
    merged.push(bubble);
  }
  const result = merged;
  if (
    original &&
    result.length === original.length &&
    result.every((message, index) => message === original[index])
  ) {
    return original;
  }
  return result;
}
