// Per-turn timing for the readout above the composer. The bridge supplies
// the real start timestamp while a turn runs and the exact duration plus
// terminal outcome when it settles; this module only formats and classifies
// those values so the state transitions can be pinned in tests.

export type TurnOutcome = 'finished' | 'cancelled' | 'failed';

export interface TurnTiming {
  /** Unix epoch milliseconds at the real turn start, while running. */
  startedAt: number | null;
  /** Exact elapsed milliseconds for the last settled turn. */
  durationMs: number | null;
  outcome: TurnOutcome | null;
}

export const EMPTY_TURN_TIMING: TurnTiming = {
  startedAt: null,
  durationMs: null,
  outcome: null,
};

export type TurnPhase = 'idle' | 'working' | TurnOutcome;

export function turnPhase(isStreaming: boolean, timing: TurnTiming, latestDurationMs?: number): TurnPhase {
  if (isStreaming) return 'working';
  // The settled reply already carries this readout. Keep the composer as
  // a fallback when the turn ended without a visible message duration.
  if (latestDurationMs === timing.durationMs) return 'idle';
  if (timing.durationMs !== null && timing.outcome !== null) return timing.outcome;
  return 'idle';
}

/** Format an elapsed duration as MM:SS, or H:MM:SS once it reaches an hour. */
export function formatElapsed(milliseconds: number): string {
  const totalSeconds = Number.isFinite(milliseconds) ? Math.max(0, Math.floor(milliseconds / 1000)) : 0;
  const seconds = totalSeconds % 60;
  const totalMinutes = Math.floor(totalSeconds / 60);
  const minutes = totalMinutes % 60;
  const hours = Math.floor(totalMinutes / 60);
  const ss = String(seconds).padStart(2, '0');
  if (hours > 0) return `${hours}:${String(minutes).padStart(2, '0')}:${ss}`;
  return `${String(totalMinutes).padStart(2, '0')}:${ss}`;
}

export function elapsedLabel(
  phase: TurnPhase,
  elapsedMs: number,
  isArabic: boolean,
): string | null {
  const formatted = formatElapsed(elapsedMs);
  switch (phase) {
    case 'working':
      return isArabic ? `جارٍ العمل… ${formatted}` : `Working… ${formatted}`;
    case 'finished':
      return isArabic ? `انتهى خلال ${formatted}` : `Finished in ${formatted}`;
    case 'cancelled':
      return isArabic ? `أُلغي بعد ${formatted}` : `Cancelled after ${formatted}`;
    case 'failed':
      return isArabic ? `فشل بعد ${formatted}` : `Failed after ${formatted}`;
    case 'idle':
      return null;
  }
}
