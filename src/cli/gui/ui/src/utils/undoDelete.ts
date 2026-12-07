/**
 * Deferred delete with a short undo window.
 *
 * Choosing "Delete" hides the item and starts a timer. Undo within the window
 * restores it and nothing is ever deleted. Otherwise the real delete runs.
 *
 * Rules the UI relies on:
 *  - Only one item waits at a time. Requesting a second delete commits the
 *    first one immediately.
 *  - An item stays hidden from the moment it is requested until its commit has
 *    settled, so a list that only drops the row after an async delete finishes
 *    never shows it flashing back.
 *  - If the commit fails, the item becomes visible again and `onError` runs.
 *  - `flush()` commits whatever is pending now. Call it when the owner goes
 *    away (unmount) so a chosen delete is finished rather than dropped.
 *
 * It holds no React state and takes injectable timers so it can be tested.
 */

export interface UndoDeleteState<T> {
  /** The item currently inside its undo window, if any. */
  pending: T | null;
  /** Ids to hide: the pending item plus any whose commit is still in flight. */
  hiddenIds: ReadonlySet<string>;
}

export interface UndoDeleteOptions<T extends { id: string }> {
  delayMs: number;
  /** Performs the real delete. A throw or rejection counts as a failure. */
  commit: (item: T) => void | Promise<void>;
  onChange: (state: UndoDeleteState<T>) => void;
  onError?: (item: T, error: unknown) => void;
  setTimer?: (callback: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}

export interface UndoDelete<T extends { id: string }> {
  request: (item: T) => void;
  /** Cancels the pending delete. Returns false when there was nothing to undo. */
  undo: () => boolean;
  /** Commits the pending delete now, if there is one. */
  flush: () => void;
  getState: () => UndoDeleteState<T>;
}

export function createUndoDelete<T extends { id: string }>(options: UndoDeleteOptions<T>): UndoDelete<T> {
  const setTimer = options.setTimer ?? ((callback, ms) => setTimeout(callback, ms));
  const clearTimer = options.clearTimer ?? (handle => clearTimeout(handle as ReturnType<typeof setTimeout>));

  let pending: T | null = null;
  let timer: unknown = null;
  const inFlight = new Set<string>();

  const snapshot = (): UndoDeleteState<T> => {
    const hiddenIds = new Set(inFlight);
    if (pending) hiddenIds.add(pending.id);
    return { pending, hiddenIds };
  };
  const emit = () => options.onChange(snapshot());

  const stopTimer = () => {
    if (timer !== null) {
      clearTimer(timer);
      timer = null;
    }
  };

  const settle = (item: T, error?: { failed: true; reason: unknown }) => {
    inFlight.delete(item.id);
    if (error) options.onError?.(item, error.reason);
    emit();
  };

  const flush = () => {
    if (!pending) return;
    const item = pending;
    stopTimer();
    pending = null;
    inFlight.add(item.id);
    emit();

    let result: void | Promise<void>;
    try {
      result = options.commit(item);
    } catch (reason) {
      settle(item, { failed: true, reason });
      return;
    }
    Promise.resolve(result).then(
      () => settle(item),
      reason => settle(item, { failed: true, reason }),
    );
  };

  return {
    request(item) {
      flush();
      pending = item;
      timer = setTimer(() => {
        timer = null;
        flush();
      }, options.delayMs);
      emit();
    },
    undo() {
      if (!pending) return false;
      stopTimer();
      pending = null;
      emit();
      return true;
    },
    flush,
    getState: snapshot,
  };
}
