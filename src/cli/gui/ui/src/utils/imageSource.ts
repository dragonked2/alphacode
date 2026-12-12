/** Compare image values exactly without allocating serialized base64 copies. */
export function sameImageSources(
  left: readonly string[] | undefined | null,
  right: readonly string[] | undefined | null,
): boolean {
  if (left === right) return true;
  if ((left?.length ?? 0) !== (right?.length ?? 0)) return false;
  return !left?.length || left.every((source, index) => source === right?.[index]);
}
