import { useEffect, useState } from 'react';

/**
 * True only once `active` has stayed true for `delayMs`. It drops back to false the moment `active` does.
 *
 * Used for loading placeholders: a load that finishes within the delay never shows one, so quick chat
 * switches do not flash a skeleton for a frame or two before the real content arrives.
 */
export function useDelayedFlag(active: boolean, delayMs: number): boolean {
  const [elapsed, setElapsed] = useState(false);
  useEffect(() => {
    if (!active) {
      setElapsed(false);
      return;
    }
    const timer = window.setTimeout(() => setElapsed(true), delayMs);
    return () => window.clearTimeout(timer);
  }, [active, delayMs]);
  return active && elapsed;
}
