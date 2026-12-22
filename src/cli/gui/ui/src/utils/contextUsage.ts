/** Percentage shown to the user; values above 100 preserve real overage. */
export function contextUsagePercent(used: number, limit: number): number {
  if (!Number.isFinite(used) || !Number.isFinite(limit) || limit <= 0) return 0;
  return Math.round((Math.max(0, used) / limit) * 100);
}

/** Progressbar values must remain in their declared 0–100 range. */
export function contextProgressPercent(percent: number): number {
  if (!Number.isFinite(percent)) return 0;
  return Math.min(100, Math.max(0, percent));
}
