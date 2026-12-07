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
): SteerReconciliation {
  // Newly injected contents since the previous snapshot. The injected
  // list only grows during a turn and resets when the next prompt folds
  // the steers into the record; a reset carries no new consumption (any
  // injection was already reported by the snapshot that first showed it),
  // so a non-extending list diffs to nothing.
  const newlyInjected = startsWithList(serverInjected, previousInjected)
    ? serverInjected.slice(previousInjected.length)
    : previousInjected.length === 0
      ? [...serverInjected]
      : [];

  const pool = [...previous];
  const consumed: SteerEntry[] = [];
  for (const content of newlyInjected) {
    const index = pool.findIndex(entry => entry.content === content);
    if (index >= 0) consumed.push(pool.splice(index, 1)[0]);
  }

  // Align the survivors to the server's queue, oldest match first. Any
  // server item with no surviving entry is a steer we have not mirrored
  // yet (queued before this client attached, or by another client); any
  // survivor the server no longer lists left without being injected.
  const entries: SteerEntry[] = [];
  const added: SteerEntry[] = [];
  for (const content of serverQueued) {
    const index = pool.findIndex(entry => entry.content === content);
    if (index >= 0) {
      entries.push(pool.splice(index, 1)[0]);
    } else {
      const entry: SteerEntry = { id: makeId(), content };
      entries.push(entry);
      added.push(entry);
    }
  }

  return {
    entries,
    added,
    consumed,
    discarded: pool,
    injected: [...serverInjected],
  };
}
