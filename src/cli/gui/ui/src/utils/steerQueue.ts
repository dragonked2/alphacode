// Reconciliation between the server's steering-queue snapshots and the
// transcript entries that mirror them.
//
// The server reports two lists for the owned chat on every live update:
// the steers still waiting (`queued_steers`) and the steers it has already
// injected into the running turn (`injected_steers`, in injection order).
// The bridge keeps one transcript entry per queued steer so the user can
// see the message inside the conversation, and this module decides, from
// a pair of consecutive snapshots, which entries are new, which were
// consumed by the model, and which vanished without being consumed
// (cleared by the user, or dropped when the conversation was reset).
//
// Consumption is matched oldest-first by content — the same rule the
// server itself uses when it retires a queue entry on injection — so two
// identical texts queued back to back resolve in send order: when one is
// injected, the oldest matching entry is the one that was consumed.

export interface SteerEntry {
  id: string;
  content: string;
}

export interface SteerReconciliation {
  /** Entries still waiting, aligned to the server's queue order. */
  entries: SteerEntry[];
  /** Entries that appeared in the queue since the previous snapshot. */
  added: SteerEntry[];
  /** Entries the model has now received (present in the injected list). */
  consumed: SteerEntry[];
  /** Entries that left the queue without being injected. */
  discarded: SteerEntry[];
  /** The injected snapshot to diff the next update against. */
  injected: string[];
}

function startsWithList(list: string[], prefix: string[]): boolean {
  if (prefix.length > list.length) return false;
  return prefix.every((item, index) => list[index] === item);
}

export function reconcileSteers(
  previous: SteerEntry[],
  previousInjected: string[],
  serverQueued: string[],
  serverInjected: string[],
  makeId: () => string,
  pendingLocal: readonly string[] = [],
): SteerReconciliation {
  // Newly injected contents since the previous snapshot. The injected
  // list only grows during a turn and resets when the next prompt folds
  // the steers into the record; a reset carries no new consumption (any
  // injection was already reported by the snapshot that first showed it),
  // so a non-extending list diffs to nothing.
  const extendsPrevious = startsWithList(serverInjected, previousInjected);
  if (extendsPrevious && serverInjected.length === previousInjected.length &&
      serverQueued.length === previous.length &&
      previous.every((entry, index) => entry.content === serverQueued[index])) {
    return { entries: previous, added: [], consumed: [], discarded: [], injected: previousInjected };
  }

  // FIFO buckets avoid repeated scans and splices on long queues. Track
  // original positions to preserve discard order across different texts.
  const buckets = new Map<string, { indices: number[]; cursor: number }>();
  previous.forEach((entry, index) => {
    const bucket = buckets.get(entry.content);
    if (bucket) bucket.indices.push(index);
    else buckets.set(entry.content, { indices: [index], cursor: 0 });
  });
  const taken = new Set<number>();
  const take = (content: string) => {
    const bucket = buckets.get(content);
    if (!bucket || bucket.cursor === bucket.indices.length) return undefined;
    const index = bucket.indices[bucket.cursor++];
    taken.add(index);
    return previous[index];
  };

  const consumed: SteerEntry[] = [];
  if (extendsPrevious && serverInjected.length > previousInjected.length) {
    // A fast delivery may skip the queued snapshot entirely. Reconstruct
    // only sends still awaiting a local echo, never remote history.
    const local = new Map<string, number>();
    for (const text of pendingLocal) local.set(text, (local.get(text) ?? 0) + 1);
    for (let i = previousInjected.length; i < serverInjected.length; i++) {
      const content = serverInjected[i];
      const entry = take(content);
      if (entry) {
        consumed.push(entry);
      } else {
        const count = local.get(content) ?? 0;
        if (count === 0) continue;
        local.set(content, count - 1);
        consumed.push({ id: makeId(), content });
      }
    }
  }

  const added: SteerEntry[] = [];
  const entries = serverQueued.map(content => {
    const existing = take(content);
    if (existing) return existing;
    const entry = { id: makeId(), content };
    added.push(entry);
    return entry;
  });
  return {
    entries,
    added,
    consumed,
    discarded: previous.filter((_, index) => !taken.has(index)),
    injected: [...serverInjected],
  };
}
