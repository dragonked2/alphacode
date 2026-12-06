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
}

export interface TranscriptWindow<T extends MergeableMessage> {
  messageCount: number;
  messages: T[];
}

function payloadMatchesLocal<T extends MergeableMessage>(payload: T, local: T): boolean {
  if (payload.role !== local.role) return false;
  if (payload.content === local.content) return true;
  // The server truncates each message; its copy is a prefix of the full
  // local text. Empty payload content only matches empty local content
  // (handled above) — never everything via startsWith('').
  return payload.content.length > 0 && local.content.startsWith(payload.content);
}

export function mergeTranscriptMessages<T extends MergeableMessage>(
  existing: T[],
  payload: TranscriptWindow<T>,
): T[] {
  if (payload.messages.length === 0) return existing;

  const completed: T[] = [];
  const streaming: T[] = [];
  for (const message of existing) {
    (message.isStreaming ? streaming : completed).push(message);
  }

  // Align the payload against the local completed list by longest
  // common subsequence over the match predicate. The payload is a small
  // window (≤40 messages), so the quadratic table stays tiny; the walk
  // emits local objects for matched pairs (full text, stable identity),
  // inserts unmatched payload messages at their in-order position, and
  // keeps unmatched local messages where they are.
  const localCount = completed.length;
  const payloadCount = payload.messages.length;
  const lcs: number[][] = Array.from({ length: localCount + 1 }, () =>
    new Array<number>(payloadCount + 1).fill(0),
  );
  for (let i = localCount - 1; i >= 0; i--) {
    for (let j = payloadCount - 1; j >= 0; j--) {
      lcs[i][j] = payloadMatchesLocal(payload.messages[j], completed[i])
        ? lcs[i + 1][j + 1] + 1
        : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    }
  }

  // Nothing in the payload matches anything local and the server history
  // is no longer than the local one: the history was replaced (cleared
  // or rewound), so the payload is the whole record now. Streaming
  // bubbles still survive below.
  if (
    lcs[0][0] === 0 &&
    completed.length > 0 &&
    payload.messageCount <= completed.length
  ) {
    return finishMerge(payload.messages, streaming);
  }

  const merged: T[] = [];
  let i = 0;
  let j = 0;
  while (i < localCount && j < payloadCount) {
    if (
      payloadMatchesLocal(payload.messages[j], completed[i]) &&
      lcs[i][j] === lcs[i + 1][j + 1] + 1
    ) {
      merged.push(completed[i]);
      i++;
      j++;
    } else if (lcs[i][j + 1] >= lcs[i + 1][j]) {
      merged.push(payload.messages[j]);
      j++;
    } else {
      merged.push(completed[i]);
      i++;
    }
  }
  while (i < localCount) merged.push(completed[i++]);
  while (j < payloadCount) merged.push(payload.messages[j++]);

  return finishMerge(merged, streaming, existing);
}

function finishMerge<T extends MergeableMessage>(
  merged: T[],
  streaming: T[],
  original?: T[],
): T[] {
  const surviving = streaming.filter(
    bubble =>
      !merged.some(
        message =>
          message.role === 'assistant' &&
          bubble.content.length > 0 &&
          message.content === bubble.content,
      ),
  );
  const result = [...merged, ...surviving];
  if (
    original &&
    result.length === original.length &&
    result.every((message, index) => message === original[index])
  ) {
    return original;
  }
  return result;
}
