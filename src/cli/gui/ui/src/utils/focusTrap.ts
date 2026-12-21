/** Pure focus-cycling math, kept free of the DOM so it can be unit tested. */
export function nextFocusIndex(current: number, count: number, backwards: boolean): number {
  if (count <= 0) return -1;
  if (current < 0 || current >= count) return backwards ? count - 1 : 0;
  if (backwards) return current === 0 ? count - 1 : current - 1;
  return current === count - 1 ? 0 : current + 1;
}

export const FOCUSABLE_SELECTOR =
  'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

interface RadioLike {
  type: string;
  name: string;
  form: unknown;
  checked: boolean;
}

/** Browsers expose one Tab stop per named radio group: its checked member,
 * or the first enabled member when nothing is checked. */
export function isRadioTabStop<T extends RadioLike>(radio: T, radios: readonly T[]): boolean {
  if (radio.type !== 'radio' || !radio.name) return true;
  const group = radios.filter(candidate => candidate.type === 'radio'
    && candidate.name === radio.name && candidate.form === radio.form);
  return (group.find(candidate => candidate.checked) ?? group[0]) === radio;
}
