// Streaming-render stability policy for the chat transcript.
//
// Root causes of the "flashing while the agent types" report this encodes:
// 1. Markdown was re-parsed on every animation frame for replies under
//    2 KiB (throttle delay 0), so partial markdown constructs (tables,
//    fences, lists) repeatedly collapsed and re-expanded — visible flicker
//    plus layout shift on every token batch.
// 2. Every new assistant segment (a fresh message id at each tool boundary)
//    played the enter fade, so a tool-heavy turn flashed once per segment.
// 3. The browser's own scroll anchoring fought the transcript follower,
//    producing scroll jumps while content grew above the viewport.
//
// The policy: parse at a calm cadence while streaming (the settled text is
// always rendered immediately when streaming ends), never animate a
// streaming row in, and let the follower own scroll position.

/** Minimum ms between markdown re-parses of a streaming reply. */
export const STREAMING_PARSE_FLOOR_MS = 75;

export function streamingParseDelay(contentLength: number, streaming: boolean): number {
  if (!streaming) return 0;
  if (contentLength < 2048) return STREAMING_PARSE_FLOOR_MS;
  if (contentLength < 16384) return 100;
  if (contentLength < 65536) return 140;
  return Math.min(1000, Math.max(200, Math.ceil(contentLength * 0.0006)));
}

/** Enter animation is for settled arrivals only; a streaming row (or a new
 *  segment minted at a tool boundary mid-turn) must appear without a fade,
 *  otherwise every segment boundary reads as a flash. */
export function shouldAnimateEnter(isStreaming: boolean | undefined, settled: boolean, switching: boolean): boolean {
  return !switching && !settled && !isStreaming;
}

/** While following, growth is pinned by the follower; while reading, the
 *  viewport must not move at all. Either way the browser's scroll
 *  anchoring must not also adjust scrollTop — two owners = jitter. */
export const TRANSCRIPT_OVERFLOW_ANCHOR = 'none';
