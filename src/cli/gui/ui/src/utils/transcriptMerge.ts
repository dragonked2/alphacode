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

export function mergeTranscriptMessages<T extends MergeableMessage>(
  existing: T[],
  payload: TranscriptWindow<T>,
): T[] {
  if (payload.messages.length === 0) return existing;

  // The usual live update repeats the same tail while the current reply
  // grows. Compare just the window and leave any live bubbles in place.
  if (!existing.length) return payload.messages.slice();
  let tail = existing.length;
  let matched = payload.messages.length;
  while (tail && matched) {
    const local = existing[--tail];
    if (local.isStreaming || local.delivery === 'discarded') continue;
    if (!payloadMatchesLocal(payload.messages[matched - 1], local)) break;
    matched--;
  }
  if (!matched) return existing;

  const completed: T[] = [];
  const streaming: T[] = [];
  for (const message of existing) {
    (message.isStreaming ? streaming : completed).push(message);
  }

  // Compute LCS lengths from the next row and right-hand neighbor.
  // Keep one rolling score row and one byte per decision,
  // avoiding thousands of per-message arrays for long-running sessions.
  const localCount = completed.length;
  const payloadCount = payload.messages.length;
  const scores = new Uint32Array(payloadCount + 1);
  const decisions = new Uint8Array(localCount * payloadCount);
  const MATCH = 1, INSERT = 2;
  for (let i = localCount - 1; i >= 0; i--) {
    let diagonal = 0;
    for (let j = payloadCount - 1; j >= 0; j--) {
      const below = scores[j];
      if (payloadMatchesLocal(payload.messages[j], completed[i])) {
        scores[j] = diagonal + 1;
        decisions[i * payloadCount + j] = MATCH;
      } else if (scores[j + 1] > below ||
                 (scores[j + 1] === below && completed[i].delivery !== 'discarded')) {
        scores[j] = scores[j + 1];
        decisions[i * payloadCount + j] = INSERT;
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
    payload.messageCount <= completed.filter(message => !message.delivery).length
  ) {
    return finishMerge([...payload.messages, ...completed.filter(message => message.delivery)], streaming,
      payload.messages[payloadCount - 1]);
  }

  const merged: T[] = [];
  let i = 0;
  let j = 0;
  while (i < localCount && j < payloadCount) {
    const decision = decisions[i * payloadCount + j];
    if (decision === MATCH) {
      merged.push(completed[i]);
      i++;
      j++;
    } else if (decision === INSERT) {
      merged.push(payload.messages[j]);
      j++;
    } else {
      merged.push(completed[i]);
      i++;
    }
  }
  while (i < localCount) merged.push(completed[i++]);
  // Only a newly appended answer can finish a live bubble. Earlier
  // answers with identical text (e.g. "Done") belong to older prompts.
  const newTail = j < payloadCount ? payload.messages[payloadCount - 1] : undefined;
  while (j < payloadCount) merged.push(payload.messages[j++]);

  return finishMerge(merged, streaming, newTail, existing);
}

function finishMerge<T extends MergeableMessage>(
  merged: T[],
  streaming: T[],
  newTail: T | undefined,
  original?: T[],
): T[] {
  let retired = false;
  for (const bubble of streaming) {
    if (!retired && newTail?.role === 'assistant' && !newTail.isStreaming &&
        bubble.content.length > 0 && bubble.content === newTail.content) {
      retired = true;
      continue;
    }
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
